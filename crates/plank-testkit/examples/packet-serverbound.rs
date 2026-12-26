//! Decodes official 26.4 encodings of serverbound packets with Plank's codecs.
//!
//! `cargo xtask packet-oracle --serverbound` lets the official 26.4 codecs encode instances of
//! every serverbound packet (`target/packet-oracle/serverbound.jsonl`). This program passes each
//! one through the same path a 26.4 connection uses, and writes what Plank reads beside what the
//! official decoder reads to `target/packet-oracle/serverbound-plank.jsonl`. It also compares
//! the session keys of the 26.4 login with the official derivation (`crypto.jsonl`).
//!
//! ```text
//! cargo xtask packet-oracle --serverbound
//! cargo run -p plank-testkit --example packet-serverbound
//! cargo run -p plank-testkit --example packet-serverbound
//! ```
//!
//! The same for a 26.3 connection, with the official 26.3 codecs:
//!
//! ```text
//! cargo xtask packet-oracle --serverbound --version 26.3 --out target/packet-oracle-26.3/report.jsonl
//! cargo run -p plank-testkit --example packet-serverbound -- 26.3
//! ```

#![allow(
    clippy::print_stdout,
    reason = "a report printed for whoever runs the oracle"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use plank_data::GameVersion;
use plank_items::wire::Writer;
use plank_items::{ComponentType, ComponentValue, ItemId, defaults};
use plank_protocol::packets::play::command::{CommandNode, CommandNodeKind, Commands};
use plank_protocol::packets::{configuration, handshake, login, play, status};
use plank_protocol::session_crypto::{
    PublicPeerInfo, SessionCommonInfo, SessionKeyPair, SessionKeys, Side,
};
use plank_protocol::types::VarInt;
use plank_protocol::version::VersionAdapter;
use plank_protocol::{Encode, State, decode_exact, frame::split_packet_id, version_ids};
use serde_json::{Value, json};

/// What Plank reads from one packet of a client, as text.
fn read(adapter: &VersionAdapter, state: &str, packet: &[u8]) -> Result<String> {
    let known = |text: String, unknown: bool| if unknown { "UNKNOWN".to_owned() } else { text };
    Ok(match state {
        "handshake" => {
            let (_, body) = split_packet_id(packet)?;
            format!("{:?}", decode_exact::<handshake::Intention>(body)?)
        }
        "status" => {
            let packet = adapter.serverbound(State::Status, packet)?;
            let read = status::Serverbound::decode_packet(&packet)?;
            let unknown = matches!(read, status::Serverbound::Unknown(_));
            known(format!("{read:?}"), unknown)
        }
        "login" => {
            // The connection picks the 26.4 login packets by name.
            let (id, body) = split_packet_id(packet)?;
            let name = version_ids::table(adapter.session().family(), "login", "serverbound")
                .and_then(|table| table.name_of(id))
                .context("login id")?;
            match name {
                "minecraft:hello" => format!("{:?}", decode_exact::<login::Hello>(body)?),
                "minecraft:key" if adapter.session() == GameVersion::V26_3 => {
                    format!("{:?}", decode_exact::<login::Key>(body)?)
                }
                "minecraft:key" => {
                    format!("{:?}", decode_exact::<login::v26_4::KeyResponse>(body)?)
                }
                "minecraft:custom_query_answer" => {
                    format!("{:?}", decode_exact::<login::CustomQueryAnswer>(body)?)
                }
                "minecraft:login_acknowledged" => {
                    format!("{:?}", decode_exact::<login::LoginAcknowledged>(body)?)
                }
                "minecraft:options_applied" => {
                    format!("{:?}", decode_exact::<login::v26_4::OptionsApplied>(body)?)
                }
                _ => "UNKNOWN".to_owned(),
            }
        }
        "configuration" => {
            let packet = adapter.serverbound(State::Configuration, packet)?;
            let read = configuration::Serverbound::decode_packet(&packet)?;
            let unknown = matches!(read, configuration::Serverbound::Unknown(_));
            known(format!("{read:?}"), unknown)
        }
        _ => {
            let packet = adapter.serverbound(State::Play, packet)?;
            let read = play::Serverbound::decode_packet(&packet)?;
            let unknown = matches!(read, play::Serverbound::Unknown(_));
            known(format!("{read:?}"), unknown)
        }
    })
}

fn packets(dir: &Path, version: GameVersion) -> Result<()> {
    let adapter = VersionAdapter::new(version);
    let mut out = String::new();
    let (mut read_count, mut failed, mut unknown) = (0, 0, Vec::new());
    for line in std::fs::read_to_string(dir.join("serverbound.jsonl"))?.lines() {
        let case: Value = serde_json::from_str(line)?;
        let text = |key: &str| case[key].as_str().unwrap_or_default().to_owned();
        let (state, name) = (text("state"), text("packet"));
        let plank = match read(&adapter, &state, &unhex(&text("hex"))?) {
            Ok(read) => {
                if read == "UNKNOWN" {
                    let label = format!("{state} {name}");
                    if !unknown.contains(&label) {
                        unknown.push(label);
                    }
                } else {
                    read_count += 1;
                }
                read
            }
            Err(error) => {
                failed += 1;
                println!("FAILED {state} {name} {}: {error:#}", text("case"));
                format!("ERROR {error:#}")
            }
        };
        writeln!(
            out,
            "{}",
            json!({
                "state": state, "packet": name, "case": text("case"), "hex": text("hex"),
                "plank": plank, "vanilla": text("vanilla"),
            })
        )?;
    }
    std::fs::write(dir.join("serverbound-plank.jsonl"), out)?;
    println!("serverbound: {read_count} cases read, {failed} rejected");
    for name in unknown {
        println!("  not decoded (Unknown): {name}");
    }
    Ok(())
}

fn crypto(dir: &Path) -> Result<()> {
    let mut equal = 0;
    for line in std::fs::read_to_string(dir.join("crypto.jsonl"))?.lines() {
        let case: Value = serde_json::from_str(line)?;
        let text = |key: &str| case[key].as_str().unwrap_or_default().to_owned();
        let array = |key: &str| -> Result<[u8; 32]> {
            unhex(&text(key))?
                .try_into()
                .map_err(|_| anyhow::anyhow!("{key} is not 32 bytes"))
        };
        let server = SessionKeyPair::from_secret(array("server_private")?);
        let client = array("client_public")?;
        let keys = SessionKeys::derive(
            &server.shared_secret(&client),
            SessionCommonInfo {
                protocol_version: GameVersion::V26_4.protocol(),
                salt: text("salt").parse()?,
                authentication_requested: case["authenticate"] == true,
            },
            PublicPeerInfo {
                name: "server".to_owned(),
                public_key: server.public_key(),
            },
            PublicPeerInfo {
                name: text("name"),
                public_key: client,
            },
        )?;
        let plain: Vec<u8> = (0..40u8).map(|i| i.wrapping_mul(5)).collect();
        let mut to_client = plain.clone();
        keys.outbound_cipher(Side::Server).encrypt(&mut to_client);
        let mut to_server = unhex(&text("to_server"))?;
        keys.inbound_cipher(Side::Server).decrypt(&mut to_server);
        let same = keys.integrity_digest().as_slice() == unhex(&text("integrity"))?
            && keys.authentication_digest() == text("digest")
            && to_client == unhex(&text("to_client"))?
            && to_server == plain;
        if same {
            equal += 1;
        } else {
            println!("FAILED session keys for {} {}", text("name"), text("salt"));
        }
    }
    println!("session keys: {equal} cases equal to the official derivation");
    Ok(())
}

/// Writes the largest command tree of the recorded sessions (the operator's) in the form of the
/// oracle's `commands-vanilla.tsv`, one line per node.
fn command_tree(dir: &Path) -> Result<()> {
    let frames = dir.join("../packet-tap").join(GameVersion::V26_4.family());
    let mut best: Option<Commands> = None;
    for entry in std::fs::read_dir(&frames).context("packet-tap folder")? {
        let path = entry?.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "frames")
        {
            continue;
        }
        let bytes = std::fs::read(&path)?;
        let mut rest = bytes.get(5..).unwrap_or_default();
        while let Some((head, tail)) = rest.split_at_checked(5) {
            let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
            let Some((packet, next)) = tail.split_at_checked(usize::try_from(length)?) else {
                break;
            };
            rest = next;
            let (id, mut body) = split_packet_id(packet)?;
            if head[0] != 2 || id != plank_protocol::ids::play::clientbound::COMMANDS {
                continue;
            }
            let tree = Commands::decode_for(GameVersion::V26_4, &mut body)?;
            if best
                .as_ref()
                .is_none_or(|b| b.nodes.len() < tree.nodes.len())
            {
                best = Some(tree);
            }
        }
    }
    let Some(tree) = best else {
        println!("command tree: no session recorded, run packet-session first");
        return Ok(());
    };
    let mut out = String::new();
    let mut stack: Vec<(String, i32)> = children(&tree, tree.root_index.0, "")?;
    let mut count = 0;
    while let Some((path, index)) = stack.pop() {
        count += 1;
        let node = node(&tree, index)?;
        let (kind, parser, suggestions) = match &node.kind {
            CommandNodeKind::Argument {
                parser,
                suggestions,
                ..
            } => {
                let mut bytes = Vec::new();
                VarInt(parser.id).encode(&mut bytes)?;
                bytes.extend_from_slice(&parser.properties);
                let suggestions = suggestions
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), ToString::to_string);
                ("argument", hex(&bytes), suggestions)
            }
            _ => ("literal", "-".to_owned(), "-".to_owned()),
        };
        writeln!(
            out,
            "{path}\t{kind}\t{}\t{}\t{parser}\t{suggestions}\t{}",
            if node.executable { "executable" } else { "-" },
            if node.restricted { "restricted" } else { "-" },
            match node.redirect {
                Some(target) => format!("redirect {}", name(&self::node(&tree, target)?.kind)),
                None => "-".to_owned(),
            }
        )?;
        stack.extend(children(&tree, index, &path)?);
    }
    std::fs::write(dir.join("commands-plank.tsv"), out)?;
    println!("command tree: {count} nodes of Plank's operator tree written");
    Ok(())
}

/// The type id and the value of a component as a client of the session's version gets them: the
/// end of a slot packet with a stone that has only this component.
fn component(
    adapter: &VersionAdapter,
    ty: ComponentType,
    value: &ComponentValue,
) -> Result<Vec<u8>> {
    let id = version_ids::table(plank_data::version::NAME, "play", "clientbound")
        .and_then(|table| table.id_of("minecraft:container_set_slot"))
        .context("slot packet")?;
    let mut packet = Vec::new();
    VarInt(id).encode(&mut packet)?;
    // Container 0, state 0, slot 0; one stone, one component added, none removed.
    packet.extend([0, 0, 0, 0, 1, 1, 1, 0]);
    let head = packet.len();
    VarInt(i32::from(ty.raw())).encode(&mut packet)?;
    value.write_wire(ty, &mut Writer::new(&mut packet))?;
    let packet = adapter.clientbound(State::Play, &packet)?;
    Ok(packet.get(head..).context("short slot packet")?.to_vec())
}

/// Compares the default components of every item with the bytes of the official codec
/// (`components-vanilla.tsv`). Bytes that only differ in order are counted apart: maps have none.
fn components(dir: &Path, version: GameVersion) -> Result<()> {
    let adapter = VersionAdapter::new(version);
    let official = std::fs::read_to_string(dir.join("components-vanilla.tsv"))?;
    let mut official: BTreeMap<(String, String), String> = official
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t').map(str::to_owned);
            Some(((fields.next()?, fields.next()?), fields.next()?))
        })
        .collect();
    let (mut equal, mut reordered) = (0, 0);
    let mut wrong: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for raw in 0u32.. {
        let Some(item) = ItemId::from_raw(raw) else {
            break;
        };
        for (ty, value) in defaults::of(item).iter() {
            let (ours, bytes) = match component(&adapter, ty, value) {
                Ok(bytes) => (hex(&bytes), bytes),
                Err(error) => (format!("error {error:#}"), Vec::new()),
            };
            let key = (item.to_string(), ty.to_string());
            let Some(theirs) = official.remove(&key) else {
                let text = format!("{item}: not in the official defaults");
                wrong.entry(key.1).or_default().push(text);
                continue;
            };
            let mut sorted = bytes.clone();
            sorted.sort_unstable();
            let mut other = if theirs.starts_with("error") {
                Vec::new()
            } else {
                unhex(&theirs)?
            };
            other.sort_unstable();
            if ours == theirs {
                equal += 1;
            } else if sorted == other {
                reordered += 1;
            } else {
                let text = format!("{item}: Plank {ours}, official {theirs}");
                wrong.entry(key.1).or_default().push(text);
            }
        }
    }
    for ((item, ty), theirs) in official {
        let text = format!("{item}: missing in Plank, official {theirs}");
        wrong.entry(ty).or_default().push(text);
    }
    println!("default components of {version}: {equal} equal, {reordered} in another order");
    for (ty, items) in wrong {
        let first = items.first().map_or("", String::as_str);
        println!("  DIFFERENT {ty} ({} items): {first:.600}", items.len());
    }
    Ok(())
}

fn node(tree: &Commands, index: i32) -> Result<&CommandNode> {
    tree.nodes
        .get(usize::try_from(index)?)
        .context("command node index")
}

fn name(kind: &CommandNodeKind) -> &str {
    match kind {
        CommandNodeKind::Root => "",
        CommandNodeKind::Literal { name } | CommandNodeKind::Argument { name, .. } => name,
    }
}

fn children(tree: &Commands, index: i32, path: &str) -> Result<Vec<(String, i32)>> {
    node(tree, index)?
        .children
        .iter()
        .rev()
        .map(|&child| {
            let name = name(&node(tree, child)?.kind);
            let path = if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path} {name}")
            };
            Ok((path, child))
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn unhex(text: &str) -> Result<Vec<u8>> {
    (0..text.len())
        .step_by(2)
        .map(|at| {
            let pair = text.get(at..at + 2).context("odd hex")?;
            Ok(u8::from_str_radix(pair, 16)?)
        })
        .collect()
}

fn main() -> Result<()> {
    // Stacks of a 26.3 session go through the item translator.
    plank_app::install_protocol_hooks();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let version = match std::env::args().nth(1) {
        Some(name) => {
            GameVersion::parse(&name).with_context(|| format!("unknown version {name}"))?
        }
        None => GameVersion::V26_4,
    };
    // As the server does at its start: item defaults and other data are read per version.
    plank_data::game_data::install(version);
    // The stacks and components below are translated through the registries read
    // from the official server jars.
    plank_mojang::testing::install_registries()?;
    ensure!(
        plank_data::game_data::current() == version,
        "the game data is not that of {version}"
    );
    println!("session version and game data: {version}");
    if version == GameVersion::V26_3 {
        // Only to compare: the server has no component reader of its own today (see
        // `plank-app`'s `protocol_hooks` test).
        plank_testkit::stacks::install();
        let dir = root.join("packet-oracle-26.3");
        packets(&dir, version)?;
        return components(&dir, version);
    }
    let dir = root.join("packet-oracle");
    packets(&dir, version)?;
    crypto(&dir)?;
    command_tree(&dir)?;
    components(&dir, version)
}
