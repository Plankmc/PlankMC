//! What a player keeps over a death and over the return from the end credits, on Paper and on
//! Plank in both game versions (26.3 and 26.4).
//!
//! Every value is set to something that is not its default, partly through a player file that
//! both servers load and partly by commands and packets. It is then read before the death, on
//! the death (or credits) screen, right after the respawn and a few seconds later, by
//! `data get` and other commands, by the packets the respawn sends and by the saved player file.
//!
//! * [`respawn_keeps_26_3`] and [`respawn_keeps_26_4`] run the same five scenes: a death without
//!   `keep_inventory` (`Dee`), a death with it (`Kip`), the return through the end credits
//!   (`Cred`), a spectator that watches another entity (`Spec`) and a flying creative player
//!   (`Crea`). A row is compared cell by cell; values that run with the clock are compared by
//!   class (held or gone).
//!
//! Values that differ for another reason than the respawn are left out, each with a row
//! "Open" in `docs/known-differences.md` or read from a source both servers have:
//!
//! * "Player flags from the file are not applied": `CustomName`, `Silent`, `NoGravity`,
//!   `Glowing` and `Invulnerable` (their synched values and the glowing flag are masked, and
//!   `Invulnerable` is not set), and the invisible flag of a spectator;
//! * "`/data get entity` of a player": the inventory, ender chest, selected slot, recipe
//!   book, previous game mode, abilities, shoulders and `seenCredits` are read from the saved
//!   file, the live item probes and the packets instead;
//! * "Keys a saved player carries": `waypoint_transmit_range` and `attack_damage` are
//!   left out of the saved attribute lists, and an empty `equipment` counts as none;
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_respawn::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing the table are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear multi-phase scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::time::Duration;

use plank_anvil::nbt_file::{encode_gzip_nbt, read_gzip_nbt};
use plank_data::GameVersion;
use plank_nbt::{Compound, Tag};
use plank_protocol::State;
use plank_protocol::packets::play::EntityDataValue;
use plank_protocol::packets::play::{
    ClientCommand, ClientCommandAction, ClientTickEnd, InteractionHand, MovePlayerPos,
    PlayerCombatKill, PlayerCommand, PlayerPosition, RecipeBookChangeSettings, RecipeBookType,
    Respawn, ServerboundPlayerAbilities, SetCamera, SetCarriedItem, SetEntityData, SetEntityLink,
    SetHealth, SetPassengers, UpdateAttributes, UpdateMobEffect, UseItem, player_command_action,
};
use plank_protocol::types::VarInt;
use plank_testkit::client::{Captured, LoginOptions, Session};
use plank_testkit::living_cases::{entry, render_line};
use plank_testkit::rcon::Rcon;
use plank_testkit::tick_cases::{Kind, TickServer, TickSetup, data_value_text};
use plank_types::offline_uuid;

const DEE: &str = "Dee";
const KIP: &str = "Kip";
const CRED: &str = "Cred";
const SPEC: &str = "Spec";
const CREA: &str = "Crea";
const TWICE: &str = "Twice";
const OBS: &str = "Obs";

/// The overworld of `flat_all_dimensions` is sandstone up to y 3: players stand at y 4.
const WORLD_SPAWN: &str = "setworldspawn 0 4 0";

const LEVELS: [&str; 3] = [
    "minecraft:overworld",
    "minecraft:the_nether",
    "minecraft:the_end",
];

/// `(scene, key, phase)` to the compared text.
type Rows = BTreeMap<(String, String, String), String>;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup(version: GameVersion) -> TickSetup {
    let mut base = TickSetup::default().with_dimensions("minecraft:flat_all_dimensions");
    base.version = version;
    base
}

// ---------------------------------------------------------------------------------------------
// The player files
// ---------------------------------------------------------------------------------------------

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

fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.into_iter().map(Tag::Double).collect())
}

/// The values no command can set on a player, written into the file both servers load.
fn edit_player(world: &std::path::Path, name: &str) {
    let mut data = read_player(world, name);
    data.insert("Fire", Tag::Short(6000));
    data.insert("TicksFrozen", Tag::Int(4000));
    if name != CRED {
        data.insert("PortalCooldown", Tag::Int(6000));
    }
    data.insert("current_explosion_impact_pos", doubles([3.5, 4.0, 4.5]));
    data.insert("ignore_fall_damage_from_current_explosion", Tag::Byte(1));
    data.insert("current_impulse_context_reset_grace_time", Tag::Int(6000));
    data.insert("Score", Tag::Int(77));
    data.insert("XpSeed", Tag::Int(1234));
    let mut last = Compound::new();
    last.insert("dimension", Tag::String("minecraft:the_nether".into()));
    last.insert("pos", Tag::IntArray(vec![11, 12, 13]));
    data.insert("LastDeathLocation", Tag::Compound(last));
    data.insert("seenCredits", Tag::Byte(i8::from(name == DEE)));
    let path = player_file(world, name);
    std::fs::write(&path, encode_gzip_nbt(&data).unwrap()).unwrap();
    let old = path.with_extension("dat_old");
    if old.exists() {
        std::fs::remove_file(old).unwrap();
    }
}

/// The top-level keys of a player file that are compared.
const FILE_KEYS: &[&str] = &[
    "current_explosion_impact_pos",
    "locator_bar_icon",
    "Health",
    "Air",
    "Fire",
    "fall_distance",
    "TicksFrozen",
    "PortalCooldown",
    "Tags",
    "attributes",
    "active_effects",
    "AbsorptionAmount",
    "SelectedItemSlot",
    "Score",
    "XpLevel",
    "XpP",
    "XpTotal",
    "XpSeed",
    "foodLevel",
    "foodSaturationLevel",
    "foodExhaustionLevel",
    "abilities",
    "playerGameType",
    "previousPlayerGameType",
    "recipeBook",
    "Inventory",
    "equipment",
    "EnderItems",
    "LastDeathLocation",
    "respawn",
    "ignore_fall_damage_from_current_explosion",
    "current_impulse_context_reset_grace_time",
    "seenCredits",
    "RootVehicle",
];

/// The saved attribute list without the instances of the "Keys a saved player carries" row of `docs/known-differences.md`.
fn without_carried_instances(scene: &str, key: &str, tag: &Tag) -> Tag {
    let Tag::List(list) = tag else {
        return tag.clone();
    };
    if key != "attributes" {
        return tag.clone();
    }
    // The row names `attack_damage` for the spectator and the creative player only.
    let other_mode = matches!(scene, "spectator" | "creative");
    let carried = |entry: &Tag| {
        matches!(entry, Tag::Compound(c) if match c.string("id") {
            Some("minecraft:waypoint_transmit_range") => true,
            Some("minecraft:attack_damage") => other_mode,
            _ => false,
        })
    };
    Tag::List(list.iter().filter(|e| !carried(e)).cloned().collect())
}

/// A tag as text with compound keys and list elements sorted and durations reduced to
/// infinite or finite.
fn canon(key: &str, tag: &Tag) -> String {
    match tag {
        Tag::Compound(c) => {
            let mut parts: Vec<String> = c
                .iter()
                .map(|(k, v)| format!("{k}:{}", canon(k, v)))
                .collect();
            parts.sort();
            format!("{{{}}}", parts.join(","))
        }
        Tag::List(list) => {
            let mut parts: Vec<String> = list.iter().map(|v| canon(key, v)).collect();
            if !matches!(key, "Pos" | "current_explosion_impact_pos") {
                parts.sort();
            }
            format!("[{}]", parts.join(","))
        }
        Tag::Int(d) if key == "duration" && *d >= 0 => "finite".to_owned(),
        other => format!("{other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------
// Values read by command
// ---------------------------------------------------------------------------------------------

/// The `data get entity` paths, the ones that run with the clock first.
const PATHS: &[&str] = &[
    "current_explosion_impact_pos",
    "locator_bar_icon",
    "Fire",
    "Air",
    "TicksFrozen",
    "fall_distance",
    "PortalCooldown",
    "foodLevel",
    "foodSaturationLevel",
    "foodExhaustionLevel",
    "Health",
    "AbsorptionAmount",
    "current_impulse_context_reset_grace_time",
    "ignore_fall_damage_from_current_explosion",
    "Score",
    "XpLevel",
    "XpP",
    "XpTotal",
    "XpSeed",
    "attributes[{id:\"minecraft:max_health\"}].base",
    "attributes[{id:\"minecraft:step_height\"}].base",
    "attributes[{id:\"minecraft:gravity\"}].base",
    "attributes[{id:\"minecraft:armor\"}].modifiers[{id:\"plank:perm\"}].amount",
    "active_effects[{id:\"minecraft:resistance\"}].duration",
    "active_effects[{id:\"minecraft:speed\"}].amplifier",
    "active_effects[{id:\"minecraft:speed\"}].duration",
    "active_effects[{id:\"minecraft:speed\"}].hidden_effect.amplifier",
    "active_effects[{id:\"minecraft:fire_resistance\"}].duration",
    "active_effects[{id:\"minecraft:absorption\"}].amplifier",
    "playerGameType",
    "Tags",
    "LastDeathLocation",
    "respawn.pos",
    "respawn.forced",
    "SelectedItem.id",
    "SelectedItem.count",
];

/// The transient and effect modifiers, which are not saved: `(attribute, modifier)`.
const MODIFIERS: &[(&str, &str)] = &[
    ("minecraft:movement_speed", "minecraft:sprinting"),
    ("minecraft:movement_speed", "minecraft:effect.speed"),
    ("minecraft:movement_speed", "minecraft:powder_snow"),
    ("minecraft:attack_damage", "plank:held"),
];

/// The attributes the worn and held items change.
const ATTRIBUTES: &[&str] = &[
    "minecraft:armor",
    "minecraft:armor_toughness",
    "minecraft:max_health",
    "minecraft:sneaking_speed",
    "minecraft:submerged_mining_speed",
];

fn number(text: &str) -> Option<f64> {
    text.trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .parse()
        .ok()
}

/// The compared form of a value: those that run with the clock become a class.
fn class(path: &str, text: &str) -> String {
    let value = number(text);
    let held = |held: bool| if held { "held" } else { "none" }.to_owned();
    match (path, value) {
        (
            "Fire"
            | "TicksFrozen"
            | "fall_distance"
            | "PortalCooldown"
            | "current_impulse_context_reset_grace_time"
            | "foodExhaustionLevel"
            | "AbsorptionAmount",
            Some(v),
        ) => held(v > 0.0),
        ("Air", Some(v)) => if v >= 300.0 { "full" } else { "used" }.to_owned(),
        // Arrows, the bee and freezing take a different amount on each run.
        ("Health", Some(v)) => {
            if v >= 26.0 {
                "26".to_owned()
            } else if (v - 20.0).abs() < 1.0e-6 {
                "20".to_owned()
            } else {
                "hurt".to_owned()
            }
        }
        // Only the seed written into the player files is compared, not a drawn one.
        ("XpSeed", Some(v)) => if (v - 1234.0).abs() < 0.5 {
            "1234"
        } else {
            "drawn"
        }
        .to_owned(),
        ("foodLevel", Some(v)) => if v >= 20.0 { "20" } else { "drained" }.to_owned(),
        ("foodSaturationLevel", Some(v)) => if (v - 5.0).abs() < 1.0e-6 {
            "5"
        } else {
            "drained"
        }
        .to_owned(),
        (p, Some(v)) if p.ends_with(".duration") => {
            if v < 0.0 { "infinite" } else { "finite" }.to_owned()
        }
        _ => text.to_owned(),
    }
}

// ---------------------------------------------------------------------------------------------
// One server
// ---------------------------------------------------------------------------------------------

struct Run<'a> {
    kind: Kind,
    server: &'a TickServer,
    rcon: Rcon,
    rows: Rows,
    /// The statistics before each death, by `scene objective`.
    before: BTreeMap<String, i64>,
    observer: Option<Session>,
}

impl Run<'_> {
    fn put(&mut self, scene: &str, key: &str, phase: &str, value: impl Into<String>) {
        self.rows.insert(
            (scene.to_owned(), key.to_owned(), phase.to_owned()),
            value.into(),
        );
    }

    fn cmd(&mut self, command: &str) -> String {
        self.rcon.command(command).unwrap().trim().to_owned()
    }

    fn rule(&mut self, rule: &str) {
        for level in LEVELS {
            self.cmd(&format!("execute in {level} run gamerule {rule}"));
        }
    }

    async fn pump(&mut self, session: &mut Session, millis: u64) {
        let slices = (millis / 50).max(1);
        for _ in 0..slices {
            session.pump_for(Duration::from_millis(50)).await.unwrap();
            session.send(&ClientTickEnd).await.unwrap();
            if let Some(observer) = self.observer.as_mut() {
                observer.pump_for(Duration::from_millis(1)).await.unwrap();
            }
        }
    }

    async fn join(&self, name: &str) -> Session {
        let login = LoginOptions::for_version(self.server.addr(), self.server.version);
        let mut session = Session::join_login(self.server.addr(), name, &login)
            .await
            .unwrap();
        session.wait_ready().await.unwrap();
        session.stay_dead();
        session
    }

    async fn snapshot(&mut self, session: &mut Session, scene: &str, name: &str, phase: &str) {
        println!("step {:?} {scene} {phase}", self.kind);
        for path in PATHS {
            let answer = self.cmd(&format!("data get entity {name} {path}"));
            let value = answer
                .split_once("entity data: ")
                .map_or_else(|| "absent".to_owned(), |(_, v)| v.to_owned());
            if matches!(
                *path,
                "Health" | "foodSaturationLevel" | "foodExhaustionLevel"
            ) {
                println!("raw {:?} {scene} {phase} {path} {value}", self.kind);
            }
            let compared = class(path, &value);
            self.put(scene, path, phase, compared);
        }
        for (attribute, id) in MODIFIERS {
            let answer = self.cmd(&format!(
                "attribute {name} {attribute} modifier value get {id}"
            ));
            // The reply's wording differs (the attribute's display name); only the value counts.
            let value = answer.rsplit_once(" is ").map_or_else(
                || "none".to_owned(),
                |(_, v)| number(v).map_or_else(|| answer.clone(), |v| format!("{v:.6}")),
            );
            self.put(scene, &format!("modifier {id}"), phase, value);
        }
        for attribute in ATTRIBUTES {
            let answer = self.cmd(&format!("attribute {name} {attribute} get"));
            let value = answer.rsplit_once(" is ").map_or_else(
                || answer.clone(),
                |(_, v)| number(v).map_or_else(|| answer.clone(), |v| format!("{v:.6}")),
            );
            self.put(scene, &format!("value {attribute}"), phase, value);
        }
        let score = self.cmd(&format!("scoreboard players get {name} kept"));
        self.put(scene, "scoreboard entry", phase, score);
        let team = self.cmd("team list red");
        self.put(
            scene,
            "team membership",
            phase,
            team.contains(name).to_string(),
        );
        for objective in ["sincedeath", "sincerest"] {
            let answer = self.cmd(&format!("scoreboard players get {name} {objective}"));
            println!("raw {:?} {scene} {phase} {answer}", self.kind);
            let ticks = answer
                .split_whitespace()
                .find_map(|w| w.parse::<i64>().ok());
            let compared = match ticks {
                None => answer,
                Some(ticks) => {
                    let key = format!("{scene} {objective}");
                    if phase == "before" {
                        self.before.insert(key, ticks);
                        "counted".to_owned()
                    } else {
                        let before = self.before.get(&key).copied().unwrap_or(0);
                        statistic_class(phase, before, ticks)
                    }
                }
            };
            self.put(scene, &format!("statistic {objective}"), phase, compared);
        }
        for (slot, item) in [
            ("hotbar.2", "minecraft:snowball"),
            ("hotbar.4", "minecraft:stick"),
            ("enderchest.0", "minecraft:diamond"),
        ] {
            let answer = self.cmd(&format!("execute if items entity {name} {slot} {item}"));
            self.put(
                scene,
                &format!("live item {slot}"),
                phase,
                items_count(&answer),
            );
        }
        let vehicle = self.cmd(&format!(
            "execute as {name} on vehicle run data get entity @s Tags"
        ));
        self.put(
            scene,
            "rides a vehicle",
            phase,
            vehicle.contains("entity data").to_string(),
        );
        let leash = self.cmd(&format!(
            "data get entity @e[type=minecraft:cow,tag=cow{name},limit=1] leash"
        ));
        self.put(
            scene,
            "leash held",
            phase,
            leash.contains("entity data").to_string(),
        );
        self.pump(session, 100).await;
    }

    /// Puts the non-default values on `name`, who is joined.
    async fn prepare(&mut self, session: &mut Session, name: &str, scene: &str) {
        self.cmd(&format!("gamemode survival {name}"));
        self.cmd(&format!("tp {name} 2.5 4 2.5 0 0"));
        self.pump(session, 1000).await;
        for command in [
            format!("attribute {name} minecraft:max_health base set 26"),
            format!("attribute {name} minecraft:step_height base set 1"),
            format!("attribute {name} minecraft:armor modifier add plank:perm 3 add_value"),
            format!("effect give {name} minecraft:resistance infinite 1"),
            format!("effect give {name} minecraft:fire_resistance infinite 0"),
            format!("effect give {name} minecraft:absorption infinite 2"),
            format!("effect give {name} minecraft:speed 600 0"),
            format!("effect give {name} minecraft:speed 300 2"),
            format!("xp add {name} 10 levels"),
            format!("xp add {name} 30 points"),
            format!("tag {name} add kept_tag"),
            format!("scoreboard players set {name} kept 7"),
            format!("team join red {name}"),
            format!("spawnpoint {name} 5 4 5"),
            format!("recipe give {name} minecraft:beacon"),
            format!("item replace entity {name} enderchest.0 with minecraft:diamond 3"),
            format!(
                "item replace entity {name} hotbar.4 with minecraft:stick[attribute_modifiers=[{{type:\"minecraft:attack_damage\",id:\"plank:held\",amount:4,operation:\"add_value\",slot:\"mainhand\"}}]]"
            ),
            format!(
                "item replace entity {name} armor.head with minecraft:diamond_helmet[minecraft:enchantments={{\"minecraft:aqua_affinity\":1}}]"
            ),
            format!("item replace entity {name} armor.chest with minecraft:diamond_chestplate"),
            format!(
                "item replace entity {name} armor.legs with minecraft:diamond_leggings[minecraft:enchantments={{\"minecraft:swift_sneak\":1,\"minecraft:binding_curse\":1}}]"
            ),
            format!(
                "item replace entity {name} armor.feet with minecraft:diamond_boots[minecraft:enchantments={{\"minecraft:vanishing_curse\":1}}]"
            ),
            format!("waypoint modify {name} color red"),
            format!("gamemode adventure {name}"),
        ] {
            self.cmd(&command);
            self.pump(session, 50).await;
        }
        session
            .send(&RecipeBookChangeSettings {
                book_type: RecipeBookType::Crafting,
                is_open: true,
                is_filtering: true,
            })
            .await
            .unwrap();
        // A cooldown from one use of a snowball.
        self.arm_snowballs(session, name).await;
        let before = self.snowballs(name);
        self.throw(session).await;
        let after = self.snowballs(name);
        self.put(
            scene,
            "first snowball use",
            "before",
            format!("{before} -> {after}"),
        );
        session.send(&SetCarriedItem { slot: 4 }).await.unwrap();
        let own = session.trace().own_entity_id().unwrap();
        session
            .send(&PlayerCommand {
                entity_id: VarInt(own),
                action: VarInt(player_command_action::START_SPRINTING),
                data: VarInt(0),
            })
            .await
            .unwrap();
        // Food drains.
        self.cmd(&format!("effect give {name} minecraft:hunger 2 255"));
        // The "since" statistics must be well above what they reach again after a restart.
        self.pump(session, 7500).await;
    }

    async fn arm_snowballs(&mut self, session: &mut Session, name: &str) {
        self.cmd(&format!(
            "item replace entity {name} hotbar.2 with minecraft:snowball[use_cooldown={{seconds:600,cooldown_group:\"plank:long\"}}] 4"
        ));
        session.send(&SetCarriedItem { slot: 2 }).await.unwrap();
        self.pump(session, 300).await;
    }

    async fn throw(&mut self, session: &mut Session) {
        session
            .send(&UseItem {
                hand: InteractionHand::MainHand,
                sequence: VarInt(1),
                yaw: 180.0,
                pitch: -30.0,
            })
            .await
            .unwrap();
        self.pump(session, 500).await;
    }

    fn snowballs(&mut self, name: &str) -> String {
        let answer = self.cmd(&format!(
            "execute if items entity {name} hotbar.2 minecraft:snowball"
        ));
        items_count(&answer)
    }

    /// The state that only lasts a moment, set right before the value is read.
    async fn moment(&mut self, session: &mut Session, name: &str) {
        if name == DEE || name == CRED {
            self.cmd(&format!(
                "execute at {name} run summon minecraft:arrow ~ ~2.6 ~ {{Motion:[0.0,-1.0,0.0],damage:0.5d}}"
            ));
            // No stingers here: whether a summoned bee stings within a few seconds varies
            // from run to run; `plank-app`'s `respawn_keeps` tests their reset.
            self.pump(session, 3000).await;
        }
        if name == KIP {
            // No gravity attribute: hovering is no offence on either server.
            self.cmd(&format!("attribute {name} minecraft:gravity base set 0"));
            self.cmd(&format!("tp {name} 10.5 24 10.5"));
            self.pump(session, 500).await;
            for step in 1..=3 {
                session
                    .send(&MovePlayerPos {
                        x: 10.5,
                        y: 24.0 - 2.0 * f64::from(step),
                        z: 10.5,
                        flags: 0,
                    })
                    .await
                    .unwrap();
                self.pump(session, 100).await;
            }
        }
    }

    /// The own synched values as last sent before the death.
    fn seen_rows(&mut self, session: &Session, scene: &str) {
        let own = session.trace().own_entity_id().unwrap();
        let mut latest: BTreeMap<u8, String> = BTreeMap::new();
        for packet in &session.trace().packets {
            if packet.state == State::Play && short(packet) == "set_entity_data" {
                let data: SetEntityData = packet.decode_spawn_form().unwrap();
                if data.entity_id.0 == own {
                    for item in data.items {
                        latest.insert(item.index, data_row(item.index, &item.value));
                    }
                }
            }
        }
        for (index, value) in latest {
            // No flag set reads the same as no flags ever sent.
            if index == 0 && value == "b0" {
                continue;
            }
            self.put(scene, &format!("own data {index}"), "before", value);
        }
    }

    /// Sends the respawn request and reads the values and the packets that follow.
    async fn respawn(&mut self, session: &mut Session, scene: &str, name: &str) {
        let mark = session.mark();
        session
            .send(&ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            })
            .await
            .unwrap();
        let back = session
            .pump_until(Duration::from_secs(20), &mut |t| {
                t.packets
                    .get(mark..)
                    .unwrap_or_default()
                    .iter()
                    .any(|p| short(p) == "respawn")
            })
            .await
            .unwrap();
        assert!(back, "{:?} {scene}: no respawn packet", self.kind);
        session.wait_ready().await.unwrap();
        self.snapshot(session, scene, name, "after").await;
        self.pump(session, 3000).await;
        self.packet_rows(session, scene, mark);
        self.snapshot(session, scene, name, "later").await;
    }

    /// What the packets from the respawn on tell the respawned player.
    fn packet_rows(&mut self, session: &Session, scene: &str, mark: usize) {
        let own = session.trace().own_entity_id().unwrap();
        let names = BTreeMap::from([(own, "self".to_owned())]);
        let packets: Vec<&Captured> = session.trace().packets[mark..]
            .iter()
            .filter(|p| p.state == State::Play)
            .collect();
        let mut latest: BTreeMap<String, String> = BTreeMap::new();
        let mut listed: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for packet in packets {
            match short(packet) {
                "set_entity_data" => {
                    let data: SetEntityData = packet.decode_spawn_form().unwrap();
                    if data.entity_id.0 == own {
                        for item in data.items {
                            let value = data_row(item.index, &item.value);
                            latest.insert(format!("own data {}", item.index), value);
                        }
                    }
                }
                "update_attributes" => {
                    let update: UpdateAttributes = packet.decode_spawn_form().unwrap();
                    if update.entity_id.0 == own {
                        for a in update.attributes {
                            let mut modifiers: Vec<String> = a
                                .modifiers
                                .iter()
                                .map(|m| format!("{} {} op{}", m.id, m.amount, m.operation.0))
                                .collect();
                            modifiers.sort();
                            latest.insert(
                                format!(
                                    "own attribute {}",
                                    entry("minecraft:attribute", a.attribute.0)
                                ),
                                format!("{} {modifiers:?}", a.base),
                            );
                        }
                    }
                }
                "update_mob_effect" => {
                    let e: UpdateMobEffect = packet.decode_spawn_form().unwrap();
                    if e.entity_id.0 == own {
                        listed.entry("effects sent").or_default().push(format!(
                            "{} amp {} flags {} {}",
                            entry("minecraft:mob_effect", e.effect.0),
                            e.amplifier.0,
                            e.flags,
                            if e.duration.0 < 0 {
                                "infinite"
                            } else {
                                "finite"
                            },
                        ));
                    }
                }
                "respawn" => {
                    let r: Respawn = packet.decode_spawn_form().unwrap();
                    latest.insert(
                        "respawn packet portal cooldown".to_owned(),
                        class("PortalCooldown", &r.spawn.portal_cooldown.0.to_string()),
                    );
                    latest.insert(
                        "respawn packet".to_owned(),
                        render_line(packet, own, &names, &[]),
                    );
                }
                "set_camera" => {
                    let c: SetCamera = packet.decode_spawn_form().unwrap();
                    listed.entry("set_camera").or_default().push(
                        if c.camera_id.0 == own {
                            "self"
                        } else {
                            "another entity"
                        }
                        .to_owned(),
                    );
                }
                "set_passengers" => {
                    let p: SetPassengers = packet.decode_spawn_form().unwrap();
                    if p.passengers.iter().any(|id| id.0 == own) {
                        listed
                            .entry("set_passengers with self")
                            .or_default()
                            .push("sent".to_owned());
                    }
                }
                "set_entity_link" => {
                    let link: SetEntityLink = packet.decode_spawn_form().unwrap();
                    listed.entry("set_entity_link").or_default().push(
                        if link.dest == own {
                            "to self"
                        } else if link.dest == 0 {
                            "none"
                        } else {
                            "to another"
                        }
                        .to_owned(),
                    );
                }
                "cooldown" | "set_experience" | "set_default_spawn_position" => {
                    let kind = match short(packet) {
                        "cooldown" => "cooldown packets",
                        "set_experience" => "set_experience packets",
                        _ => "default spawn packets",
                    };
                    listed
                        .entry(kind)
                        .or_default()
                        .push(render_line(packet, own, &names, &[]));
                }
                "game_event" => {
                    listed.entry("game events").or_default().push(render_line(
                        packet,
                        own,
                        &names,
                        &[],
                    ));
                }
                "player_position" => {
                    let p: PlayerPosition = packet.decode_spawn_form().unwrap();
                    latest.insert(
                        "last position".to_owned(),
                        format!("{} {} {}", p.x, p.y, p.z),
                    );
                }
                "set_health" => {
                    let h: SetHealth = packet.decode_spawn_form().unwrap();
                    let line = format!(
                        "health {} food {} saturation {}",
                        class("Health", &h.health.to_string()),
                        class("foodLevel", &h.food.0.to_string()),
                        class("foodSaturationLevel", &h.saturation.to_string()),
                    );
                    latest.insert("last set_health".to_owned(), line);
                }
                "player_abilities" => {
                    let line = render_line(packet, own, &names, &[]);
                    latest.insert("last abilities packet".to_owned(), line);
                }
                "set_held_slot" | "recipe_book_settings" => {
                    latest.insert(
                        format!("last {}", short(packet)),
                        format!("{:02x?}", packet.body),
                    );
                }
                _ => {}
            }
        }
        for (key, value) in latest {
            self.put(scene, &key, "packets", value);
        }
        for (key, mut values) in listed {
            values.sort();
            values.dedup();
            self.put(scene, key, "packets", values.join("; "));
        }
    }

    /// Whether the recipe given before the death is still known.
    fn recipe_probe(&mut self, scene: &str, name: &str) {
        let answer = self.cmd(&format!("recipe give {name} minecraft:beacon"));
        let known = !answer.starts_with("Unlocked");
        self.put(scene, "recipe still known", "later", known.to_string());
    }

    /// What one hit of a fixed amount takes from the respawned player.
    async fn hit_probe(&mut self, session: &mut Session, scene: &str, name: &str) {
        let before = self.hit_points(name);
        self.cmd(&format!("damage {name} 10 minecraft:cactus"));
        let after = self.hit_points(name);
        self.pump(session, 500).await;
        self.put(
            scene,
            "a hit of 10 takes",
            "later",
            format!("{:.3}", before - after),
        );
    }

    fn hit_points(&mut self, name: &str) -> f64 {
        ["Health", "AbsorptionAmount"]
            .iter()
            .map(|path| {
                let answer = self.cmd(&format!("data get entity {name} {path}"));
                answer
                    .split_once("entity data: ")
                    .and_then(|(_, v)| number(v))
                    .unwrap_or_default()
            })
            .sum()
    }

    /// Whether the cooldown still refuses a new stack of the same group.
    async fn cooldown_probe(&mut self, session: &mut Session, scene: &str, name: &str) {
        self.arm_snowballs(session, name).await;
        let before = self.snowballs(name);
        self.throw(session).await;
        let after = self.snowballs(name);
        self.put(
            scene,
            "snowball use after respawn",
            "later",
            format!("{before} -> {after}"),
        );
    }

    /// The observer is told of the respawned player under the id it had before.
    async fn observer_rows(&mut self, session: &Session, scene: &str, mark: usize) {
        let own = session.trace().own_entity_id().unwrap();
        let Some(observer) = self.observer.as_mut() else {
            return;
        };
        observer.pump_for(Duration::from_secs(3)).await.unwrap();
        let spawned = observer.trace().packets[mark..]
            .iter()
            .filter(|p| p.state == State::Play && short(p) == "add_entity")
            .any(|p| {
                let mut body = p.body.as_slice();
                <VarInt as plank_protocol::Decode>::decode(&mut body).is_ok_and(|id| id.0 == own)
            });
        self.put(
            scene,
            "observer sees add_entity with the login id",
            "packets",
            spawned.to_string(),
        );
    }

    async fn death(&mut self, scene: &str, name: &str, keep_inventory: bool) {
        let mut session = self.join(name).await;
        self.prepare(&mut session, name, scene).await;
        self.moment(&mut session, name).await;
        if name == DEE {
            // Water over the head: less air (and no fire).
            self.cmd("fill 19 4 19 21 5 21 minecraft:glass");
            self.cmd("fill 20 4 20 20 5 20 minecraft:water");
            self.cmd(&format!("tp {name} 20.5 4 20.5"));
            self.pump(&mut session, 3000).await;
        }
        self.snapshot(&mut session, scene, name, "before").await;
        self.seen_rows(&session, scene);
        self.rule(&format!("keep_inventory {keep_inventory}"));
        let mark = session.mark();
        let observed = self.observer.as_ref().map_or(0, Session::mark);
        let own = session.trace().own_entity_id().unwrap();
        self.cmd(&format!("kill {name}"));
        let died = session
            .pump_until(Duration::from_secs(20), &mut |t| {
                t.packets.get(mark..).unwrap_or_default().iter().any(|p| {
                    short(p) == "player_combat_kill"
                        && p.decode_spawn_form::<PlayerCombatKill>()
                            .is_ok_and(|k| k.player_id.0 == own)
                })
            })
            .await
            .unwrap();
        assert!(died, "{:?} {scene}: {name} did not die", self.kind);
        self.pump(&mut session, 1500).await;
        self.snapshot(&mut session, scene, name, "dead").await;
        self.cmd("kill @e[type=minecraft:item]");
        self.cmd("kill @e[type=minecraft:experience_orb]");
        self.cmd("fill 19 4 19 21 5 21 minecraft:air");
        self.respawn(&mut session, scene, name).await;
        self.observer_rows(&session, scene, observed).await;
        self.cooldown_probe(&mut session, scene, name).await;
        self.recipe_probe(scene, name);
        self.hit_probe(&mut session, scene, name).await;
        self.rule("keep_inventory false");
        session.disconnect().await.unwrap();
    }

    async fn credits(&mut self) {
        let scene = "credits";
        let name = CRED;
        let mut session = self.join(name).await;
        self.prepare(&mut session, name, scene).await;
        // He hovers in the end: without gravity no server counts that as flying.
        self.cmd(&format!("attribute {name} minecraft:gravity base set 0"));
        self.cmd(&format!(
            "execute in minecraft:the_end run tp {name} 100.5 49 0.5"
        ));
        self.pump(&mut session, 5000).await;
        self.cmd("execute in minecraft:the_end run fill 100 49 6 102 49 8 minecraft:end_portal");
        self.moment(&mut session, name).await;
        self.snapshot(&mut session, scene, name, "before").await;
        self.seen_rows(&session, scene);
        let mark = session.mark();
        let observed = self.observer.as_ref().map_or(0, Session::mark);
        self.cmd(&format!(
            "execute in minecraft:the_end run tp {name} 101.5 49.1 7.5"
        ));
        let won = session
            .pump_until(Duration::from_secs(20), &mut |t| {
                t.packets
                    .get(mark..)
                    .unwrap_or_default()
                    .iter()
                    .any(|p| short(p) == "game_event" && p.body.first() == Some(&4))
            })
            .await
            .unwrap();
        assert!(won, "{:?}: no credits", self.kind);
        self.pump(&mut session, 1500).await;
        self.snapshot(&mut session, scene, name, "dead").await;
        self.respawn(&mut session, scene, name).await;
        self.observer_rows(&session, scene, observed).await;
        self.cooldown_probe(&mut session, scene, name).await;
        self.recipe_probe(scene, name);
        self.hit_probe(&mut session, scene, name).await;
        session.disconnect().await.unwrap();
    }

    /// A second `/kill` right after a respawn that was asked for at once, and one later.
    async fn twice(&mut self) {
        let scene = "second death";
        let name = TWICE;
        let mut session = self.join(name).await;
        self.cmd(&format!("gamemode survival {name}"));
        self.cmd(&format!("tp {name} 2.5 4 12.5"));
        self.pump(&mut session, 1000).await;
        // Slow ticks: the second `/kill` falls inside the hurt window on a busy host too.
        self.cmd("tick rate 4");
        self.kill_and_respawn_at_once(&mut session, scene, name, "first")
            .await;
        let at_once = self
            .kill_and_respawn_at_once(&mut session, scene, name, "at once")
            .await;
        self.put(scene, "dies again at once", "after", at_once.to_string());
        self.pump(&mut session, 8000).await;
        let later = self
            .kill_and_respawn_at_once(&mut session, scene, name, "later")
            .await;
        self.put(scene, "dies again later", "later", later.to_string());
        self.cmd("tick rate 20");
        session.disconnect().await.unwrap();
    }

    /// Whether `/kill` kills; a death is answered by the respawn request with no wait.
    async fn kill_and_respawn_at_once(
        &mut self,
        session: &mut Session,
        scene: &str,
        name: &str,
        which: &str,
    ) -> bool {
        let mark = session.mark();
        let answer = self.cmd(&format!("kill {name}"));
        println!("raw {:?} {scene} {which}: {answer}", self.kind);
        let died = session
            .pump_until(Duration::from_secs(3), &mut |t| {
                t.packets
                    .get(mark..)
                    .unwrap_or_default()
                    .iter()
                    .any(|p| short(p) == "player_combat_kill")
            })
            .await
            .unwrap();
        if died {
            let mark = session.mark();
            session
                .send(&ClientCommand {
                    action: ClientCommandAction::PerformRespawn,
                })
                .await
                .unwrap();
            let back = session
                .pump_until(Duration::from_secs(20), &mut |t| {
                    t.packets
                        .get(mark..)
                        .unwrap_or_default()
                        .iter()
                        .any(|p| short(p) == "respawn")
                })
                .await
                .unwrap();
            assert!(back, "{:?} {scene} {which}: no respawn packet", self.kind);
            session.wait_ready().await.unwrap();
        }
        died
    }

    /// A spectator watching an armour stand, and a flying creative player.
    async fn modes(&mut self, scene: &str, name: &str) {
        let mut session = self.join(name).await;
        self.cmd(&format!("tp {name} 2.5 4 8.5"));
        self.pump(&mut session, 1000).await;
        if name == SPEC {
            self.cmd("summon minecraft:armor_stand 4.5 4 8.5 {Tags:[\"watched\"]}");
            self.cmd(&format!("gamemode spectator {name}"));
            self.pump(&mut session, 500).await;
            self.cmd(&format!(
                "spectate @e[type=minecraft:armor_stand,tag=watched,limit=1] {name}"
            ));
        } else {
            self.cmd(&format!("gamemode creative {name}"));
            self.pump(&mut session, 500).await;
            session
                .send(&ServerboundPlayerAbilities { flags: 2 })
                .await
                .unwrap();
            // A vehicle and a leashed cow over the death.
            self.cmd(&format!(
                "summon minecraft:oak_boat 2.5 4 9.5 {{Tags:[\"boat{name}\"]}}"
            ));
            let [a, b, c, d] = uuid_ints(name);
            self.cmd(&format!(
                "summon minecraft:cow 3.5 4 8.5 {{Tags:[\"cow{name}\"],NoAI:1b,PersistenceRequired:1b,leash:{{UUID:[I;{a},{b},{c},{d}]}}}}"
            ));
            self.pump(&mut session, 500).await;
            self.cmd(&format!(
                "ride {name} mount @e[type=minecraft:oak_boat,tag=boat{name},limit=1]"
            ));
        }
        // As in `prepare`: the "since" statistics must be well above a restarted count.
        self.pump(&mut session, 7500).await;
        self.snapshot(&mut session, scene, name, "before").await;
        self.seen_rows(&session, scene);
        let mark = session.mark();
        self.cmd(&format!("kill {name}"));
        self.pump(&mut session, 2000).await;
        let dead = session.trace().packets[mark..]
            .iter()
            .any(|p| short(p) == "player_combat_kill");
        self.put(scene, "dies from /kill", "dead", dead.to_string());
        if dead {
            self.snapshot(&mut session, scene, name, "dead").await;
            self.respawn(&mut session, scene, name).await;
        }
        session.disconnect().await.unwrap();
    }
}

fn file_rows(world: &std::path::Path) -> Rows {
    let mut rows = Rows::new();
    for (scene, name) in [
        ("death", DEE),
        ("death keep_inventory", KIP),
        ("credits", CRED),
        ("spectator", SPEC),
        ("creative", CREA),
    ] {
        let data = read_player(world, name);
        for key in FILE_KEYS {
            // "Keys a saved player carries": Paper writes an empty `equipment`.
            let stored = data.get(key).filter(
                |tag| !matches!(tag, Tag::Compound(c) if *key == "equipment" && c.is_empty()),
            );
            let value = stored.map_or_else(
                || "absent".to_owned(),
                |tag| {
                    let simple = match tag {
                        Tag::Short(v) => Some(v.to_string()),
                        Tag::Int(v) => Some(v.to_string()),
                        Tag::Float(v) => Some(v.to_string()),
                        Tag::Double(v) => Some(v.to_string()),
                        _ => None,
                    };
                    let tag = &without_carried_instances(scene, key, tag);
                    simple.map_or_else(|| canon(key, tag), |s| class(key, &s))
                },
            );
            rows.insert(
                (scene.to_owned(), format!("file {key}"), "file".to_owned()),
                value,
            );
        }
    }
    rows
}

/// The count of an `execute if items` answer (`0` when the test fails).
fn items_count(answer: &str) -> String {
    answer
        .rsplit_once("Count: ")
        .map_or_else(|| "0".to_owned(), |(_, v)| v.to_owned())
}

fn uuid_ints(name: &str) -> [i32; 4] {
    let bytes = *offline_uuid(name).as_bytes();
    std::array::from_fn(|i| {
        let start = i * 4;
        i32::from_be_bytes([
            bytes[start],
            bytes[start + 1],
            bytes[start + 2],
            bytes[start + 3],
        ])
    })
}

/// A "since" statistic against its value before the death. On the death screen it either
/// restarted at the death (20 ticks, the body's removal) or kept its value; later it is below
/// the old value (restarted) or above it (kept).
fn statistic_class(phase: &str, before: i64, ticks: i64) -> String {
    let text = match phase {
        "dead" if ticks < before && ticks <= 25 => "restarted, stopped",
        "dead" if ticks < before => "restarted, counting",
        "dead" if ticks - before <= 25 => "kept, stopped",
        "dead" => "kept, counting",
        _ if ticks < before => "restarted",
        _ => "kept",
    };
    text.to_owned()
}

/// One synched value in its compared form.
fn data_row(index: u8, value: &EntityDataValue) -> String {
    // "Player flags from the file are not applied": the name and its flags.
    if matches!(index, 2..=5) {
        return "left out".to_owned();
    }
    if let (0, EntityDataValue::Byte(flags)) = (index, value) {
        // Without the invisible (0x20) and glowing (0x40) bits of the same row.
        return format!("b{}", flags & !0x60);
    }
    let text = data_value_text(value);
    match index {
        1 => class("Air", &text),
        // Frozen ticks run with the clock.
        7 => class("TicksFrozen", &text),
        9 => class("Health", text.trim_end_matches('f')),
        // Effect particles follow a hash order.
        10 => format!("{} characters of particles", text.len()),
        17 => class("AbsorptionAmount", text.trim_end_matches('f')),
        _ => text,
    }
}

fn short(packet: &Captured) -> &'static str {
    let name = packet.name();
    name.strip_prefix("minecraft:").unwrap_or(name)
}

fn run_server(kind: Kind, version: GameVersion) -> Rows {
    let base = setup(version);
    // Every player joins once, so that both servers write a player file.
    let server = TickServer::start(kind, &base).unwrap();
    server.connect().unwrap().command(WORLD_SPAWN).unwrap();
    runtime().block_on(async {
        let login = LoginOptions::for_version(server.addr(), server.version);
        for name in [DEE, KIP, CRED, SPEC, CREA] {
            let mut session = Session::join_login(server.addr(), name, &login)
                .await
                .unwrap();
            session.wait_ready().await.unwrap();
            session.pump_for(Duration::from_secs(1)).await.unwrap();
            session.disconnect().await.unwrap();
        }
    });
    let world = server.stop().unwrap();
    for name in [DEE, KIP, CRED] {
        edit_player(world.path(), name);
    }

    let server = TickServer::start(kind, &base.clone().with_world(world.path())).unwrap();
    let rcon = server.connect().unwrap();
    let mut run = Run {
        kind,
        server: &server,
        rcon,
        rows: Rows::new(),
        before: BTreeMap::new(),
        observer: None,
    };
    for rule in [
        "natural_health_regeneration false",
        "spawn_mobs false",
        "spawn_monsters false",
        "mob_griefing false",
        "respawn_radius 0",
        "keep_inventory false",
    ] {
        run.rule(rule);
    }
    run.cmd(WORLD_SPAWN);
    run.cmd("difficulty easy");
    run.cmd("team add red");
    run.cmd("scoreboard objectives add kept dummy");
    run.cmd("scoreboard objectives add sincedeath minecraft.custom:minecraft.time_since_death");
    run.cmd("scoreboard objectives add sincerest minecraft.custom:minecraft.time_since_rest");
    let run = runtime().block_on(async {
        run.observer = Some(run.join(OBS).await);
        run.death("death", DEE, false).await;
        run.death("death keep_inventory", KIP, true).await;
        run.credits().await;
        run.modes("spectator", SPEC).await;
        run.modes("creative", CREA).await;
        run.twice().await;
        if let Some(observer) = run.observer.take() {
            observer.disconnect().await.unwrap();
        }
        run
    });
    let mut rows = run.rows;
    let world = server.stop().unwrap();
    rows.append(&mut file_rows(world.path()));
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
    let keys: std::collections::BTreeSet<_> = paper.keys().chain(plank.keys()).collect();
    let cell = |rows: &Rows, key: &(String, String, String)| {
        let text = rows.get(key).map_or("-", String::as_str);
        // Saved attribute lists are long, and the difference can be anywhere in them.
        let limit = if key.1 == "file attributes" {
            3000
        } else {
            240
        };
        text.chars().take(limit).collect::<String>()
    };
    // One line per value, its phases side by side.
    let mut lines: BTreeMap<(&str, &str), Vec<String>> = BTreeMap::new();
    let mut differing = 0;
    for key in keys {
        let (scene, value, phase) = key;
        let (a, b) = (cell(&paper, key), cell(&plank, key));
        let text = if paper.get(key) == plank.get(key) {
            format!("{phase}={a}")
        } else {
            differing += 1;
            format!("{phase}=DIFF(paper {a} / plank {b})")
        };
        lines.entry((scene, value)).or_default().push(text);
    }
    for ((scene, value), phases) in lines {
        println!("ROW|{version:?}|{scene}|{value}|{}", phases.join("|"));
    }
    assert!(
        differing == 0,
        "{differing} cells differ between Paper and Plank"
    );
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn respawn_keeps_26_3() {
    compare(GameVersion::V26_3);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn respawn_keeps_26_4() {
    compare(GameVersion::V26_4);
}
