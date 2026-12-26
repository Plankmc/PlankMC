//! M6 W1-E: command captures and spikes against a throwaway Paper 26.3 (flat, offline).
//!
//! Both tests are one-off research runs: `#[ignore]`, Docker only.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_commands::/)'
//! ```
//!
//! * [`stage_m6_command_fixtures`] stages the M6 packet fixtures in
//!   `target/fixture-staging/m6/` (pipeline step 1 of `tests/fixtures/26.3/README.md`): the
//!   `commands` tree at op levels 0, 2 and 4, a few `command_suggestions` answers, the merged
//!   parse-error `system_chat` messages and command feedback, plus `capture.txt` (every staged
//!   body in hex with a decoded summary) and `analysis.txt` (tree structure checks).
//! * [`command_spikes`] answers the M6 open questions that need a running Paper (offline
//!   `/op` and `/whitelist add` of a player who never joined, console and RCON log lines, the
//!   `issued server command` line, a signed command without signatures) and writes its
//!   evidence to `target/fixture-staging/m6-spikes/notes.txt`.
//!
//! The answers are recorded in `reference/m6-research/spikes.md`.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Each test is one linear research script.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use plank_nbt::Tag;
use plank_protocol::State;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{CommandNodeKind, Commands, EntityEvent};
use plank_protocol::{Decode, decode_exact};
use plank_testkit::client::{Session, SystemMessage};
use plank_testkit::fixtures::staging_dir;
use plank_testkit::paper::{PaperProps, ThrowawayExtras, ThrowawayPaper};
use plank_types::offline_uuid;

/// Quiet period after an action before its packets count as complete.
const QUIET: Duration = Duration::from_millis(800);
/// Upper bound of one drain (sessions not being drained must still answer keep-alives
/// within 30 s).
const MAX: Duration = Duration::from_secs(5);
/// How long a suggestion request may stay unanswered before it counts as "no answer".
const SUGGEST_WAIT: Duration = Duration::from_secs(3);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Starts a flat throwaway without mobs (so drains go quiet) and with no spawn spread.
fn start_paper(extras: &ThrowawayExtras) -> ThrowawayPaper {
    let world = tempfile::tempdir().unwrap();
    let paper = ThrowawayPaper::start_with(&world.path().join("new"), &PaperProps::flat(2), extras)
        .unwrap();
    for rule in [
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "gamerule mob_drops false",
        "gamerule respawn_radius 0",
    ] {
        paper.rcon(rule).unwrap();
    }
    paper.rcon("kill @e[type=!minecraft:player]").unwrap();
    // Killed mobs are removed after their 20-tick death animation.
    std::thread::sleep(Duration::from_secs(2));
    paper.rcon("kill @e[type=!minecraft:player]").unwrap();
    paper
}

/// A staging subfolder, emptied first.
fn fresh(name: &str) -> PathBuf {
    let dir = staging_dir().join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// A compact SNBT-like rendering of a tag (compound keys in stored order, which for network
/// NBT read back is the order on the wire).
fn snbt(tag: &Tag) -> String {
    match tag {
        Tag::Byte(v) => format!("{v}b"),
        Tag::Short(v) => format!("{v}s"),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => format!("{v}L"),
        Tag::Float(v) => format!("{v}f"),
        Tag::Double(v) => format!("{v}d"),
        Tag::String(s) => format!("{s:?}"),
        Tag::List(items) => format!(
            "[{}]",
            items.iter().map(snbt).collect::<Vec<_>>().join(", ")
        ),
        Tag::Compound(c) => format!(
            "{{{}}}",
            c.iter()
                .map(|(k, v)| format!("{k}: {}", snbt(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => format!("{other:?}"),
    }
}

/// Staged bodies and their description, written as files plus `capture.txt`.
struct Stage {
    dir: PathBuf,
    listing: String,
}

impl Stage {
    fn new(dir: PathBuf, header: &str) -> Self {
        Self {
            dir,
            listing: format!("{header}\n\n"),
        }
    }

    fn put(&mut self, name: &str, body: &[u8], summary: &str) {
        fs::write(self.dir.join(name), body).unwrap();
        let _ = writeln!(
            self.listing,
            "== {name} ({} bytes)\n{summary}\n{}\n",
            body.len(),
            hex(body)
        );
        println!("staged {name} ({} bytes): {summary}", body.len());
    }

    fn note(&mut self, text: &str) {
        let _ = writeln!(self.listing, "{text}");
        println!("{text}");
    }

    fn finish(self) {
        fs::write(self.dir.join("capture.txt"), self.listing).unwrap();
    }
}

/// The body of the last play packet with `id` received at or after `mark`.
fn last_body(session: &Session, mark: usize, id: i32) -> Option<Vec<u8>> {
    session
        .trace()
        .play_since(mark, id)
        .last()
        .map(|p| p.body.clone())
}

/// Drains every session until each was quiet once (keeps keep-alives answered).
async fn settle(sessions: &mut [&mut Session]) {
    for session in sessions.iter_mut() {
        session.pump_until_quiet(QUIET, MAX).await.unwrap();
    }
}

/// Joins `name` and waits until it may move, while `other` keeps answering keep-alives (a
/// session only reads while one of its methods runs).
async fn join_while(addr: std::net::SocketAddr, name: &str, other: &mut Session) -> Session {
    let joined = std::sync::atomic::AtomicBool::new(false);
    let join = async {
        let mut session = Session::join(addr, name).await.unwrap();
        session.wait_ready().await.unwrap();
        joined.store(true, std::sync::atomic::Ordering::SeqCst);
        session
    };
    let mut done =
        |_: &plank_testkit::client::JoinTrace| joined.load(std::sync::atomic::Ordering::SeqCst);
    let pump = other.pump_until(Duration::from_secs(120), &mut done);
    let (session, pumped) = tokio::join!(join, pump);
    pumped.unwrap();
    session
}

/// Structure facts of a tree, for the dedup and ordering checks (brigadier-protocol §5.3).
fn analyse(name: &str, tree: &Commands) -> String {
    let mut out = String::new();
    let nodes = &tree.nodes;
    let mut parents: BTreeMap<i32, Vec<usize>> = BTreeMap::new();
    for (index, node) in nodes.iter().enumerate() {
        for &child in &node.children {
            parents.entry(child).or_default().push(index);
        }
    }
    let shared: Vec<(i32, Vec<usize>)> = parents
        .iter()
        .filter(|(_, p)| p.len() > 1)
        .map(|(c, p)| (*c, p.clone()))
        .collect();
    let unreachable = (1..nodes.len())
        .filter(|i| !parents.contains_key(&i32::try_from(*i).unwrap()))
        .count();
    let (mut literals, mut arguments, mut redirects, mut restricted, mut executable, mut ask) =
        (0, 0, 0, 0, 0, 0);
    for node in nodes {
        match &node.kind {
            CommandNodeKind::Literal { .. } => literals += 1,
            CommandNodeKind::Argument { suggestions, .. } => {
                arguments += 1;
                if suggestions.is_some() {
                    ask += 1;
                }
            }
            CommandNodeKind::Root => {}
        }
        redirects += usize::from(node.redirect.is_some());
        restricted += usize::from(node.restricted);
        executable += usize::from(node.executable);
    }
    let root = &nodes[usize::try_from(tree.root_index.0).unwrap()];
    let roots: Vec<String> = root
        .children
        .iter()
        .map(|&c| match &nodes[usize::try_from(c).unwrap()].kind {
            CommandNodeKind::Literal { name } => name.clone(),
            other => format!("{other:?}"),
        })
        .collect();
    let _ = writeln!(
        out,
        "{name}: {} nodes ({literals} literals, {arguments} arguments, {ask} with suggestions), \
         {redirects} redirects, {restricted} restricted, {executable} executable, root index {}",
        nodes.len(),
        tree.root_index.0
    );
    let _ = writeln!(
        out,
        "  nodes with more than one parent (structural sharing): {} {:?}",
        shared.len(),
        shared.iter().take(10).collect::<Vec<_>>()
    );
    let _ = writeln!(
        out,
        "  nodes nobody points at (besides the root): {unreachable}"
    );
    let _ = writeln!(
        out,
        "  {} root commands in order: {}",
        roots.len(),
        roots.join(" ")
    );
    // Breadth-first numbering: every child index is larger than its parent's.
    let bfs = nodes
        .iter()
        .enumerate()
        .all(|(i, n)| n.children.iter().all(|&c| usize::try_from(c).unwrap() > i));
    let _ = writeln!(out, "  every child index > its parent index: {bfs}");
    out
}

/// The root command names of a tree, in order.
fn root_names(tree: &Commands) -> Vec<String> {
    let nodes = &tree.nodes;
    nodes[usize::try_from(tree.root_index.0).unwrap()]
        .children
        .iter()
        .filter_map(|&c| match &nodes[usize::try_from(c).unwrap()].kind {
            CommandNodeKind::Literal { name } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// Which root commands differ between two trees, and how many nodes are flagged
/// `restricted` in each.
fn compare_roots(a_name: &str, a: &Commands, b_name: &str, b: &Commands) -> String {
    let (ra, rb) = (root_names(a), root_names(b));
    let only_a: Vec<&String> = ra.iter().filter(|n| !rb.contains(n)).collect();
    let only_b: Vec<&String> = rb.iter().filter(|n| !ra.contains(n)).collect();
    let restricted = |t: &Commands| t.nodes.iter().filter(|n| n.restricted).count();
    format!(
        "{a_name} vs {b_name}: roots only in {a_name} {only_a:?}; only in {b_name} {only_b:?}; restricted nodes {} vs {}; node counts {} vs {}; same nodes: {}{}",
        restricted(a),
        restricted(b),
        a.nodes.len(),
        b.nodes.len(),
        a.nodes == b.nodes,
        '\n'
    )
}

fn decode_all<T: Decode>(session: &Session, id: i32, mark: usize) -> Vec<T> {
    session
        .trace()
        .play_since(mark, id)
        .map(|p| decode_exact(&p.body).unwrap())
        .collect()
}

#[test]
#[ignore = "fixture making: needs Docker (throwaway Paper)"]
fn stage_m6_command_fixtures() {
    let dir = fresh("m6");
    let mut stage = Stage::new(
        dir.clone(),
        "M6 command capture: throwaway flat Paper 26.3 (offline), Bravo listed in ops.json with \
         level 2 before the start, Alpha opped with RCON while online (level 4).",
    );
    let ops = serde_json::json!([{
        "uuid": offline_uuid("Bravo").to_string(),
        "name": "Bravo",
        "level": 2,
        "bypassesPlayerLimit": false,
    }]);
    let extras =
        ThrowawayExtras::default().file("ops.json", serde_json::to_vec_pretty(&ops).unwrap());
    let paper = start_paper(&extras);
    stage.note(&format!(
        "Paper runtime: {}",
        plank_testkit::paper::RuntimeCache::ensure().unwrap().jar
    ));
    let addr = paper.addr();
    let mut analysis = String::new();

    runtime().block_on(async {
        // Level 0: Alpha joins as a non-op.
        let mut alpha = Session::join(addr, "Alpha").await.unwrap();
        alpha.wait_ready().await.unwrap();
        settle(&mut [&mut alpha]).await;
        let own = alpha.trace().own_entity_id().unwrap();
        assert_eq!(alpha.trace().permission_level().unwrap(), Some(0));
        let trees = alpha.trace().commands_trees().unwrap();
        assert_eq!(trees.len(), 1, "one tree on join");
        let body = last_body(&alpha, 0, cb::COMMANDS).unwrap();
        stage.put(
            "commands.op0.bin",
            &body,
            &format!("commands on join of non-op Alpha (entity {own}, entity_event 24 before it)"),
        );
        analysis.push_str(&analyse("op0", &trees[0]));
        let op0_tree = trees[0].clone();

        // A non-op runs an op command.
        for message in alpha.run_command("kick Alpha").await.unwrap() {
            stage.put(
                "system_chat.level0_kick.bin",
                &message.body,
                &format!(
                    "system_chat to non-op Alpha after `/kick Alpha`: {}",
                    snbt(&message.component)
                ),
            );
        }

        // Level 2: Bravo is in ops.json with level 2.
        let mut bravo = join_while(addr, "Bravo", &mut alpha).await;
        settle(&mut [&mut bravo, &mut alpha]).await;
        assert_eq!(bravo.trace().permission_level().unwrap(), Some(2));
        let tree = bravo.trace().last_commands().unwrap().unwrap();
        let body = last_body(&bravo, 0, cb::COMMANDS).unwrap();
        stage.put(
            "commands.op2.bin",
            &body,
            "commands on join of Bravo (ops.json level 2, entity_event 26 before it)",
        );
        analysis.push_str(&analyse("op2", &tree));
        let op2_tree = tree.clone();

        // Level 4: `op Alpha` while online resends the event and the tree.
        let mark = alpha.mark();
        let answer = paper.rcon("op Alpha").unwrap();
        stage.note(&format!("rcon `op Alpha` answered {answer:?}"));
        settle(&mut [&mut alpha, &mut bravo]).await;
        let events: Vec<EntityEvent> = decode_all(&alpha, cb::ENTITY_EVENT, mark);
        let order: Vec<&str> = alpha
            .trace()
            .packets
            .iter()
            .skip(mark)
            .filter(|p| p.state == State::Play)
            .map(plank_testkit::client::Captured::name)
            .collect();
        stage.note(&format!(
            "Alpha after `op Alpha`: {order:?}; events {events:?}"
        ));
        assert_eq!(alpha.trace().permission_level().unwrap(), Some(4));
        let event = last_body(&alpha, mark, cb::ENTITY_EVENT).unwrap();
        stage.put(
            "entity_event.op4.bin",
            &event,
            "entity_event 28 (level 4) for Alpha after `op Alpha`",
        );
        let tree = alpha.trace().last_commands().unwrap().unwrap();
        let body = last_body(&alpha, mark, cb::COMMANDS).unwrap();
        stage.put(
            "commands.op4.bin",
            &body,
            "commands resent to Alpha after `op Alpha` (level 4)",
        );
        analysis.push_str(&analyse("op4", &tree));
        analysis.push_str(&compare_roots("op0", &op0_tree, "op2", &op2_tree));
        analysis.push_str(&compare_roots("op2", &op2_tree, "op4", &tree));
        let bravo_saw: Vec<String> = bravo
            .trace()
            .system_chats()
            .unwrap()
            .iter()
            .map(|m| snbt(&m.component))
            .collect();
        stage.note(&format!("Bravo system chat so far: {bravo_saw:?}"));

        // Suggestions (Alpha, level 4).
        for (file, text) in [
            ("command_suggestions.gamemode.bin", "/gamemode "),
            ("command_suggestions.tp.bin", "/tp "),
            ("command_suggestions.time_set.bin", "/time set "),
            ("command_suggestions.root.bin", "/"),
            ("command_suggestions.gamemode_zzz.bin", "/gamemode zzz"),
            ("command_suggestions.unknown.bin", "/nosuchcommand "),
            ("command_suggestions.weather.bin", "/weather "),
            ("command_suggestions.gamerule.bin", "/gamerule "),
        ] {
            let mark = alpha.mark();
            let answer = alpha.suggest(text, SUGGEST_WAIT).await.unwrap();
            match answer {
                Some(answer) => {
                    let body = alpha
                        .trace()
                        .play_since(mark, cb::COMMAND_SUGGESTIONS)
                        .find(|p| {
                            decode_exact::<plank_protocol::packets::play::CommandSuggestions>(
                                &p.body,
                            )
                            .unwrap()
                            .id == answer.id
                        })
                        .unwrap()
                        .body
                        .clone();
                    let texts: Vec<&str> =
                        answer.suggestions.iter().map(|s| s.text.as_str()).collect();
                    let tooltips = answer
                        .suggestions
                        .iter()
                        .filter(|s| s.tooltip.is_some())
                        .count();
                    stage.put(
                        file,
                        &body,
                        &format!(
                            "command_suggestions for {text:?}: id {}, start {}, length {}, {} \
                             entries ({tooltips} with tooltips): {texts:?}",
                            answer.id.0,
                            answer.start.0,
                            answer.length.0,
                            texts.len()
                        ),
                    );
                }
                None => stage.note(&format!(
                    "command_suggestion {text:?}: no answer within {SUGGEST_WAIT:?}"
                )),
            }
        }
        // The id is echoed even when requests overlap: send two at once.
        let first = alpha.request_suggestions("/gamemode zzz").await.unwrap();
        let second = alpha.request_suggestions("/gamemode c").await.unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        let first_answer = alpha.trace().suggestions_for(first).unwrap();
        let second_answer = alpha.trace().suggestions_for(second).unwrap();
        stage.note(&format!(
            "overlapping requests: id {first} (/gamemode zzz) answered: {}; id {second} \
             (/gamemode c) answered: {:?}",
            first_answer.is_some(),
            second_answer.map(|a| (a.start.0, a.length.0, a.suggestions.len()))
        ));

        // Errors and feedback (Alpha, level 4); Bravo (level 2) sees the admin broadcasts.
        for (file, command) in [
            ("system_chat.unknown_command.bin", "foo"),
            ("system_chat.incomplete_command.bin", "gamemode"),
            ("system_chat.bad_argument.bin", "gamemode bogus"),
            ("system_chat.trailing_data.bin", "tp ~ ~ ~ extra"),
            (
                "system_chat.long_input.bin",
                "gamemode creative Alpha extra_word_here",
            ),
            ("system_chat.setworldspawn.bin", "setworldspawn 1 64 2"),
            ("system_chat.spawnpoint.bin", "spawnpoint Alpha 3 64 4"),
            ("system_chat.gamemode_self.bin", "gamemode creative"),
        ] {
            let bravo_mark = bravo.mark();
            let messages = alpha.run_command(command).await.unwrap();
            settle(&mut [&mut bravo]).await;
            stage.note(&format!(
                "Alpha `/{command}`: {} system_chat",
                messages.len()
            ));
            for (i, message) in messages.iter().enumerate() {
                let name = if i == 0 {
                    file.to_owned()
                } else {
                    file.replace(".bin", &format!(".{i}.bin"))
                };
                stage.put(
                    &name,
                    &message.body,
                    &format!(
                        "system_chat to Alpha after `/{command}` (overlay {}): {}",
                        message.overlay,
                        snbt(&message.component)
                    ),
                );
            }
            let seen: Vec<SystemMessage> = bravo.trace().system_chats_since(bravo_mark).unwrap();
            for (i, message) in seen.iter().enumerate() {
                let name = file.replace("system_chat.", "admin_broadcast.").replace(
                    ".bin",
                    &if i == 0 {
                        ".bin".to_owned()
                    } else {
                        format!(".{i}.bin")
                    },
                );
                stage.put(
                    &name,
                    &message.body,
                    &format!(
                        "system_chat to Bravo (op level 2) after Alpha's `/{command}`: {}",
                        snbt(&message.component)
                    ),
                );
            }
        }

        settle(&mut [&mut alpha]).await;
    });

    let log = paper.log().unwrap();
    let issued: Vec<&str> = log
        .lines()
        .filter(|l| {
            l.contains("issued server command") || l.contains("Alpha:") || l.contains("[Rcon")
        })
        .collect();
    stage.note(&format!("log lines:\n{}", issued.join("\n")));
    fs::write(dir.join("analysis.txt"), &analysis).unwrap();
    println!("{analysis}");
    stage.finish();
}

/// Reads a JSON file out of the container.
fn read_json(paper: &ThrowawayPaper, name: &str, scratch: &Path) -> String {
    let dest = scratch.join(name);
    let _ = fs::remove_file(&dest);
    paper.copy_out(&format!("/data/{name}"), &dest).unwrap();
    fs::read_to_string(&dest).unwrap()
}

#[test]
#[ignore = "research spike: needs Docker (throwaway Paper)"]
fn command_spikes() {
    let dir = fresh("m6-spikes");
    let mut notes = String::new();
    let mut note = |text: String| {
        println!("{text}");
        notes.push_str(&text);
        notes.push('\n');
    };
    let extras = ThrowawayExtras::default().env("CREATE_CONSOLE_IN_PIPE", "true");
    let paper = start_paper(&extras);
    note(format!(
        "version: {}",
        plank_testkit::paper::RuntimeCache::ensure().unwrap().jar
    ));
    let scratch = tempfile::tempdir().unwrap();

    // (a) offline /op and /whitelist add of a player who never joined.
    let target = paper.rcon_target();
    let replies = target
        .run_all(&[
            "op NeverJoined",
            "whitelist add NeverJoined",
            "whitelist add lowerTyped",
        ])
        .unwrap();
    note(format!("native RCON replies: {replies:?}"));
    note(format!(
        "offline uuid as typed {} / lower-cased {}; lowerTyped {} / {}",
        offline_uuid("NeverJoined"),
        offline_uuid("neverjoined"),
        offline_uuid("lowerTyped"),
        offline_uuid("lowertyped")
    ));
    note(format!(
        "ops.json:\n{}",
        read_json(&paper, "ops.json", scratch.path())
    ));
    note(format!(
        "whitelist.json:\n{}",
        read_json(&paper, "whitelist.json", scratch.path())
    ));
    let properties = read_json(&paper, "server.properties", scratch.path());
    let whitelist_props: Vec<&str> = properties.lines().filter(|l| l.contains("white")).collect();
    note(format!(
        "server.properties whitelist keys: {whitelist_props:?}"
    ));

    // (b) console and RCON command log lines.
    paper.console("list").unwrap();
    paper.console("say hello from the console").unwrap();
    paper.console("gamemode creative").unwrap();
    paper.console("nosuchcommand").unwrap();
    let rcon_replies = target
        .run_all(&[
            "list",
            "say hello from rcon",
            "nosuchcommand",
            "gamemode",
            "setworldspawn 1 64 2",
        ])
        .unwrap();
    note(format!("RCON replies: {rcon_replies:?}"));

    // (g) a player's command, plain and signed without signatures.
    runtime().block_on(async {
        let mut alpha = Session::join(paper.addr(), "Alpha").await.unwrap();
        alpha.wait_ready().await.unwrap();
        alpha.pump_until_quiet(QUIET, MAX).await.unwrap();
        let messages = alpha.run_command("list").await.unwrap();
        note(format!(
            "Alpha `/list`: {:?}",
            messages
                .iter()
                .map(|m| snbt(&m.component))
                .collect::<Vec<_>>()
        ));
        let mark = alpha.mark();
        let messages = alpha.run_unanswered_command("me waves").await.unwrap();
        let names: Vec<&str> = alpha.trace().packets[mark..]
            .iter()
            .map(plank_testkit::client::Captured::name)
            .filter(|n| !n.contains("keep_alive") && !n.contains("set_time"))
            .collect();
        note(format!(
            "Alpha `/me waves` (unsigned chat_command): system {:?}, packets {names:?}",
            messages
                .iter()
                .map(|m| snbt(&m.component))
                .collect::<Vec<_>>(),
        ));
        let mark = alpha.mark();
        alpha.send_signed_command("me signed wave").await.unwrap();
        let quiet = alpha.pump_until_quiet(QUIET, MAX).await;
        note(format!(
            "Alpha signed `/me signed wave` without signatures: pump {:?}; player_chat since: \
             {}; system_chat since: {:?}; disconnect: {:?}",
            quiet.as_ref().map_err(ToString::to_string),
            alpha.trace().play_since(mark, cb::PLAYER_CHAT).count(),
            alpha
                .trace()
                .system_chats_since(mark)
                .unwrap()
                .iter()
                .map(|m| snbt(&m.component))
                .collect::<Vec<_>>(),
            alpha.trace().disconnect().map(|k| k.reason)
        ));
    });
    std::thread::sleep(Duration::from_secs(1));

    let log = paper.log().unwrap();
    let interesting: Vec<&str> = log
        .lines()
        .filter(|l| {
            [
                "issued server command",
                "There are",
                "Server]",
                "Rcon",
                "[Not Secure]",
                "Unknown",
                "Incorrect",
                "spawn",
                "game mode",
                "Game mode",
                "hello from",
                "Alpha",
                "<--",
                "NeverJoined",
                "whitelist",
                "Made",
                "Added",
                "permission",
            ]
            .iter()
            .any(|needle| l.contains(needle))
        })
        .collect();
    note(format!("latest.log excerpts:\n{}", interesting.join("\n")));
    note(format!(
        "image: {}",
        plank_testkit::paper::docker([
            "inspect",
            "--format",
            "{{.Config.Image}} {{.Image}}",
            paper.id()
        ])
        .unwrap_or_default()
        .trim()
    ));
    fs::write(dir.join("notes.txt"), notes).unwrap();
    fs::write(dir.join("latest.log"), log).unwrap();
}
