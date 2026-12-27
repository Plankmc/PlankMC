//! M7/M8 W5: block interaction on Plank and on a throwaway Paper 26.3, driven by the same
//! scripted client actions (BI §9.1, M7/M8 design §3 W5-Q, §4).
//!
//! [`blocks_differential`] runs one script against an in-process Plank (RCON enabled) and,
//! at the same time, against a throwaway Paper (flat, offline, view distance 4, simulation
//! distance 2, spawn protection 16 around a spawn at (8, -60, 8), Alpha an operator, Bravo
//! not). Alpha acts and Bravo watches; each step records, per player, the normalised packets
//! of `plank_testkit::blocks_cases` as rows:
//!
//! * `<step> @<player>`: block updates, acknowledgements, crack stages, level events, sounds,
//!   swings, block entity data, the sign editor, overlays and the entities a step spawns;
//! * `<step> @<player> menu`: screens, slots and equipment (only when one side has any);
//! * `<step> @<player> light`: `light_update`s by content (only when one side has any). A
//!   light row that differs passes only when Paper's packets, folded back where its engine cut
//!   one change in two, are exactly Plank's ([`light_as_compared`]);
//! * `hold <item> @<player>`: what putting that item into Alpha's hand brings (the other
//!   player's view of it, a recipe or an advancement it unlocks), with the same three kinds.
//!
//! The script covers the case matrix of BI §9.1: creative breaking (stone, both door halves,
//! a bed, a refused sword), survival breaking (insta-mine, stone by hand with STOP after and
//! before 0.7 and Paper's wall-clock delayed destroy, a pickaxe, an aborted obsidian, bedrock,
//! out of range, a door), placement (each face, slabs, stairs and corners, logs, torches,
//! signs with text, a refused edit and dye, doors and hinges, beds, fences, walls, panes,
//! chests, a waterlogged slab, candles, replacing grass, players in the way, the build limit,
//! spawn protection, adventure with and without `can_place_on`, spectators, the off hand,
//! skulls, lily pads), the observed spikes (S1 place sound at the clicked block, S2 double
//! overlay, S3 wall-clock digging, S6 border `light_update`, S8 one section update per door),
//! Paper's spam limiter, Efficiency, ore experience and falling sand (M10; the experience orbs'
//! values are random, so [`canonical_orbs`] compares their packet shape and award ladder), and
//! the deliberate gaps of M7/M8 (silverfish, status effects, redstone, neighbour updates, mobs,
//! workstation menus, light one tick late; the seeded loot-table chests match). At the end Bravo rejoins and the chunks of the
//! touched area are compared block by block, with their block entities and light (`world ...`
//! rows).
//!
//! The scripted client only sends movement when asked; after a teleport the script sends one
//! rotation on the ground before digging, as a vanilla client (which reports its movement every
//! tick) would. Steps that open menus Plank does not have come last, so Paper's extra menu
//! sends do not show in the later rows (menu state ids are compared as per-step increments).
//!
//! Where Paper and Plank differ on purpose, [`KNOWN_BLOCKS`] pins both values with the reason,
//! so a change on either side is noticed. Everything else must be equal.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_blocks::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// The script is one linear sequence of steps.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::Duration;

use plank_config::PlankConfig;
use plank_items::ItemStack;
use plank_net::RconSettings;
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    BlockChangedAck, BlockEntityTagQuery, InteractionHand, UseItemOn,
};
use plank_protocol::types::{BlockHitResult, VarInt, direction};
use plank_protocol::{Decode, State};
use plank_testkit::blocks_cases::{
    OWN_QUERY_IDS, border_chunks, canon, current_chunks, folded_light, is_noise, light_as_compared,
    light_before_blocks, pos_text, state_name, step_view, without_silverfish_ambient,
};
use plank_testkit::client::{Captured, Session};
use plank_testkit::compare::{ChunkView, OVERWORLD_SECTIONS, chunk_views, diff_light};
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch,
};
use plank_testkit::interaction::face_centre;
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayExtras, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::stacks;
use plank_types::{BlockPos, offline_uuid};

const VIEW_DISTANCE: u8 = 4;
const SIMULATION_DISTANCE: u8 = 2;
/// Spawn protection radius; Alpha is an operator (exempt), Bravo is not.
const SPAWN_PROTECTION: i32 = 16;
/// A step is complete once a player received nothing but connection noise for this long.
/// Measured on the test host (T1): in the recorded steps the longest wait between two such
/// packets was 252 ms on Paper (its 5-tick lid and loot events) and 147 ms on Plank, which
/// leaves four ticks of margin. Longer waits only follow set-up commands (a killed mob's
/// removal after its 20-tick death animation), whose late packets land in the next set-up's
/// drain, and Paper's experience orbs, whose pinned row varies anyway.
const QUIET: Duration = Duration::from_millis(450);
/// Upper bound of one drain.
const MAX: Duration = Duration::from_secs(8);
/// Upper bound of one wait of [`Script::handled_and_ticked`] for the answer and for the ticks.
const HANDLED_MAX: Duration = Duration::from_secs(30);
/// How long the players are read between two looks at the game time.
const TICK_POLL: Duration = Duration::from_millis(20);
/// A joining player has loaded once it received no chunk and nothing but connection noise for
/// this long.
const JOIN_QUIET: Duration = Duration::from_millis(1500);
/// Player feet height on the classic flat world (grass top at -61).
const FLOOR: i32 = -60;

/// Prints the in-process server's log with the test output (once per test binary).
fn log_to_stdout() {
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_test_writer()
        .try_init();
}

/// The first sequence number of the burst of uses.
const BURST_SEQUENCE: i32 = 1000;
/// Longer than the 300 ms over which Paper counts uses against its limit.
const LIMITER_PASSED: Duration = Duration::from_millis(400);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

// ---------------------------------------------------------------------------------------------
// The servers
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Paper,
    Plank,
}

#[allow(
    clippy::large_enum_variant,
    reason = "one harness value per test; boxing buys nothing"
)]
enum Server {
    Paper(ThrowawayPaper),
    Plank(PlankUnderTest),
}

/// `ops.json` with Alpha at level 4 (so spawn protection applies to Bravo only).
fn alpha_operator() -> String {
    serde_json::to_string_pretty(&serde_json::json!([{
        "uuid": offline_uuid("Alpha").to_string(),
        "name": "Alpha",
        "level": 4,
        "bypassesPlayerLimit": false,
    }]))
    .unwrap()
}

impl Server {
    fn start(kind: Kind) -> Self {
        let ops = alpha_operator();
        let server = match kind {
            Kind::Paper => {
                let world = tempfile::tempdir().unwrap();
                let mut props = PaperProps::flat(VIEW_DISTANCE)
                    .with("spawn-protection", &SPAWN_PROTECTION.to_string());
                props.simulation_distance = SIMULATION_DISTANCE;
                let extras = ThrowawayExtras::default().file("ops.json", ops.as_bytes());
                let paper =
                    ThrowawayPaper::start_with(&world.path().join("new"), &props, &extras).unwrap();
                println!("Paper build: {}", paper.build());
                Self::Paper(paper)
            }
            Kind::Plank => {
                let world = TempWorld::empty().unwrap();
                std::fs::write(world.server_dir().join("ops.json"), ops).unwrap();
                let mut settings = reference_settings();
                settings.view_distance = VIEW_DISTANCE;
                settings.simulation_distance = SIMULATION_DISTANCE;
                settings.spawn_protection = SPAWN_PROTECTION;
                let config = reference_world(world.path());
                let mut launch =
                    launch_config_with(&world, settings, config, None, PlankConfig::default())
                        .unwrap();
                launch.rcon = Some(RconSettings {
                    bind: SocketAddr::from(([127, 0, 0, 1], 0)),
                    password: THROWAWAY_RCON_PASSWORD.to_owned(),
                });
                Self::Plank(start_plank_launch(world, launch).unwrap())
            }
        };
        // Same world rules on both (Plank stores the rules it does not simulate). No random
        // ticks: grass under a placed block would turn to dirt at random times on Paper.
        let mut rcon = server.connect();
        for rule in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule respawn_radius 0",
            "gamerule random_tick_speed 0",
            // Silverfish released from infested stone do not hide in other stone.
            "gamerule mob_griefing false",
            "weather clear 1000000",
            "setworldspawn 8 -60 8",
        ] {
            let answer = rcon.command(rule).unwrap_or_else(|e| format!("<{e:#}>"));
            println!("{kind:?} `{rule}`: {}", answer.trim());
        }
        if kind == Kind::Paper {
            // The flat world starts with animals.
            rcon.command("kill @e[type=!minecraft:player]").unwrap();
            std::thread::sleep(Duration::from_secs(2));
            rcon.command("kill @e[type=!minecraft:player]").unwrap();
        }
        server
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Paper(_) => Kind::Paper,
            Self::Plank(_) => Kind::Plank,
        }
    }

    fn addr(&self) -> SocketAddr {
        match self {
            Self::Paper(paper) => paper.addr(),
            Self::Plank(plank) => plank.local_addr(),
        }
    }

    fn connect(&self) -> Rcon {
        let target = match self {
            Self::Paper(paper) => paper.rcon_target(),
            Self::Plank(plank) => {
                RconTarget::new(plank.rcon_addr().unwrap(), THROWAWAY_RCON_PASSWORD)
            }
        };
        target.wait_ready(Duration::from_secs(60)).unwrap()
    }
}

// ---------------------------------------------------------------------------------------------
// Reports and comparison
// ---------------------------------------------------------------------------------------------

/// What the script observed on one server: `(label, value)` rows in order.
#[derive(Debug, Default)]
struct Report {
    rows: Vec<(String, String)>,
    /// The touched chunks as a rejoining player saw them.
    world: Option<World>,
    /// Paper's report only: each light row with the chunk's cut light folded back
    /// ([`folded_light`]), for the comparison ([`light_as_compared`]).
    folded: BTreeMap<String, String>,
}

impl Report {
    /// Adds a row; a label used before gets a ` #n` suffix (both servers run the same script,
    /// so the suffixes line up).
    fn put(&mut self, label: impl Into<String>, value: impl Into<String>) -> String {
        let base = label.into();
        let mut label = base.clone();
        let mut n = 1;
        while self.rows.iter().any(|(l, _)| *l == label) {
            n += 1;
            label = format!("{base} #{n}");
        }
        self.rows.push((label.clone(), value.into()));
        label
    }
}

/// One compared value.
#[derive(Debug)]
struct Row {
    label: String,
    paper: String,
    plank: String,
}

/// Rows only one side wrote (menu, light and world rows are written when not empty) count as
/// `-` on the other side.
const NOTHING: &str = "-";

/// The rows of two reports, matched by label (in the order of the Paper report, then labels
/// only Plank has).
fn rows(paper: &Report, plank: &Report) -> Vec<Row> {
    let plank_map: BTreeMap<&str, &str> = plank
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let paper_map: BTreeMap<&str, &str> = paper
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let mut out: Vec<Row> = paper
        .rows
        .iter()
        .map(|(label, value)| Row {
            label: label.clone(),
            paper: value.clone(),
            plank: plank_map
                .get(label.as_str())
                .copied()
                .unwrap_or(NOTHING)
                .to_owned(),
        })
        .collect();
    out.extend(
        plank
            .rows
            .iter()
            .filter(|(l, _)| !paper_map.contains_key(l.as_str()))
            .map(|(l, v)| Row {
                label: l.clone(),
                paper: NOTHING.to_owned(),
                plank: v.clone(),
            }),
    );
    out
}

/// How a known difference pins one side's value.
#[derive(Debug, Clone, Copy)]
enum Expect {
    /// Exactly this value.
    Is(&'static str),
    /// A value containing this text.
    Has(&'static str),
}

impl Expect {
    fn matches(self, value: &str) -> bool {
        match self {
            Self::Is(expected) => value == expected,
            Self::Has(part) => value.contains(part),
        }
    }
}

/// A recorded difference between Paper and Plank: the row label, what each side shows and
/// why.
struct Known {
    label: &'static str,
    paper: Expect,
    plank: Expect,
    #[allow(dead_code, reason = "documentation of the difference, printed nowhere")]
    why: &'static str,
}

/// Compares the rows: equal values pass; a row listed in `known` must show the pinned value
/// on each side and must differ (a pin on equal sides is stale). Every failure is collected
/// before panicking.
fn compare(test: &str, rows: &[Row], known: &[Known]) {
    let failures = problems(rows, known);
    println!("{test}: {} rows compared", rows.len());
    assert!(
        failures.is_empty(),
        "{test}: {} problems\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// What [`compare`] fails on.
fn problems(rows: &[Row], known: &[Known]) -> Vec<String> {
    let mut failures = Vec::new();
    let mut used = BTreeSet::new();
    for row in rows {
        match known.iter().find(|k| k.label == row.label) {
            Some(k) => {
                used.insert(k.label);
                if row.paper == row.plank {
                    failures.push(format!("pin no longer needed: {} is equal", row.label));
                }
                if !(k.paper.matches(&row.paper) && k.plank.matches(&row.plank)) {
                    failures.push(format!(
                        "KNOWN DIFFERENCE CHANGED {}\n  Paper: {}\n  Plank: {}",
                        row.label, row.paper, row.plank
                    ));
                }
            }
            None if row.paper == row.plank => {}
            None => failures.push(format!(
                "DIFFERENT {}\n  Paper: {}\n  Plank: {}",
                row.label, row.paper, row.plank
            )),
        }
    }
    for k in known {
        if !used.contains(k.label) {
            failures.push(format!("KNOWN DIFFERENCE WITHOUT A ROW {}", k.label));
        }
    }
    failures
}

#[test]
fn a_pin_on_an_equal_row_is_reported() {
    let known = [Known {
        label: "a",
        paper: Expect::Has("x"),
        plank: Expect::Has("x"),
        why: "was different once",
    }];
    let row = |plank: &str| Row {
        label: "a".to_owned(),
        paper: "x".to_owned(),
        plank: plank.to_owned(),
    };
    assert_eq!(
        problems(&[row("x")], &known),
        ["pin no longer needed: a is equal"]
    );
    assert!(problems(&[row("xy")], &known).is_empty());
}

// ---------------------------------------------------------------------------------------------
// The script's players and steps
// ---------------------------------------------------------------------------------------------

/// Which player acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Alpha,
    Bravo,
}

/// The two players, the RCON connection and the report.
struct Script<'a> {
    server: &'a Server,
    rcon: Rcon,
    alpha: Session,
    bravo: Session,
    /// Player entity ids by name, for the normalisation.
    names: BTreeMap<i32, String>,
    report: Report,
    /// The transaction id of the last tag query ([`Script::handled_and_ticked`]).
    queries: i32,
}

/// Whether a packet keeps a drain going: a play packet that is not connection noise.
fn is_signal(packet: &Captured) -> bool {
    packet.state == State::Play && !is_noise(packet.id)
}

/// Whether a packet keeps a joining player's wait going: a signal or chunk data (the time,
/// keep-alives and the other noise go on arriving on an idle connection).
fn is_signal_or_chunk(packet: &Captured) -> bool {
    is_signal(packet)
        || (packet.state == State::Play
            && matches!(
                packet.id,
                cb::LEVEL_CHUNK_WITH_LIGHT | cb::CHUNK_BATCH_START | cb::CHUNK_BATCH_FINISHED
            ))
}

/// Reads `session` until no packet `active` accepts arrived for `quiet` (at most `max`).
async fn read_until_quiet(
    session: &mut Session,
    quiet: Duration,
    max: Duration,
    active: fn(&Captured) -> bool,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + max;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Ok(());
        }
        let mark = session.mark();
        let busy = session
            .pump_until(quiet.min(deadline - now), &mut |t| {
                t.packets
                    .get(mark..)
                    .is_some_and(|new| new.iter().any(active))
            })
            .await?;
        if !busy {
            return Ok(());
        }
    }
}

/// Joins `name` while `other` keeps answering keep-alives.
async fn join_while(addr: SocketAddr, name: &str, other: &mut Session) -> Session {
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

/// Reads `session` until no packet but noise arrived for [`QUIET`] (at most [`MAX`]).
async fn drain(session: &mut Session) -> anyhow::Result<()> {
    read_until_quiet(session, QUIET, MAX, is_signal).await
}

impl<'a> Script<'a> {
    async fn new(server: &'a Server) -> Self {
        let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
        alpha.wait_ready().await.unwrap();
        read_until_quiet(
            &mut alpha,
            JOIN_QUIET,
            Duration::from_secs(20),
            is_signal_or_chunk,
        )
        .await
        .unwrap();
        let mut bravo = join_while(server.addr(), "Bravo", &mut alpha).await;
        let mut names = BTreeMap::new();
        names.insert(alpha.trace().own_entity_id().unwrap(), "Alpha".to_owned());
        names.insert(bravo.trace().own_entity_id().unwrap(), "Bravo".to_owned());
        read_until_quiet(
            &mut bravo,
            JOIN_QUIET,
            Duration::from_secs(20),
            is_signal_or_chunk,
        )
        .await
        .unwrap();
        let mut script = Self {
            server,
            rcon: server.connect(),
            alpha,
            bravo,
            names,
            report: Report::default(),
            queries: 0,
        };
        script.settle().await;
        script
    }

    fn player(&mut self, who: Who) -> &mut Session {
        match who {
            Who::Alpha => &mut self.alpha,
            Who::Bravo => &mut self.bravo,
        }
    }

    fn a(&mut self) -> &mut Session {
        &mut self.alpha
    }

    /// Waits until the server has handled everything Alpha sent and a whole tick has run since:
    /// a `block_entity_tag_query` and its `tag_query` (answered on the server's thread in the
    /// order of Alpha's packets), then two ticks of game time. A quiet connection alone proves
    /// nothing: the packet may still be on its way, and what it changes (equipment,
    /// advancements, the recipe book) goes out in the tick after it was handled, where it
    /// would fall into a later step's record.
    ///
    /// This proves **Alpha's** packets handled, not Bravo's: there is no order between two
    /// connections, and Bravo, no gamemaster, gets no answer to such a query. His uses,
    /// places and digs wait for their `block_changed_ack`; his held item and sign text have
    /// only the two ticks and the quiet drain. Sign text is not ordered behind the query for
    /// either player: the server applies `sign_update` in a later task, after the text filter,
    /// and it too has only the ticks and the drain.
    async fn handled_and_ticked(&mut self) {
        self.queries += 1;
        let id = OWN_QUERY_IDS + self.queries;
        let mark = self.alpha.mark();
        self.alpha
            .send(&BlockEntityTagQuery {
                transaction_id: VarInt(id),
                pos: p(0, FLOOR, 0),
            })
            .await
            .unwrap();
        let answered = self
            .alpha
            .pump_until(HANDLED_MAX, &mut |t| {
                t.packets.get(mark..).unwrap_or_default().iter().any(|p| {
                    p.id == cb::TAG_QUERY
                        && VarInt::decode(&mut p.body.as_slice()).is_ok_and(|a| a.0 == id)
                })
            })
            .await
            .unwrap();
        assert!(answered, "no tag_query {id} within {HANDLED_MAX:?}");
        // Two ticks: the answer may have been given in the middle of one.
        let from = self.game_time();
        let deadline = tokio::time::Instant::now() + HANDLED_MAX;
        while self.game_time() < from + 2 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the game time stayed at {from}"
            );
            let (a, b) = tokio::join!(
                self.alpha.pump_for(TICK_POLL),
                self.bravo.pump_for(TICK_POLL)
            );
            a.unwrap();
            b.unwrap();
        }
    }

    /// The server's game time: the last number of `time query gametime`'s answer.
    fn game_time(&mut self) -> i64 {
        let answer = self.rcon.command("time query gametime").unwrap();
        answer
            .split(|c: char| !c.is_ascii_digit())
            .rfind(|t| !t.is_empty())
            .and_then(|t| t.parse().ok())
            .unwrap_or_else(|| panic!("time query gametime answered {answer:?}"))
    }

    /// Waits until what Alpha sent has been handled ([`Script::handled_and_ticked`], which
    /// also says what that leaves of Bravo's), then drains both
    /// players (at the same time) until each received only connection noise (sliding items,
    /// time, latency) for [`QUIET`].
    async fn settle(&mut self) {
        self.handled_and_ticked().await;
        let (a, b) = tokio::join!(drain(&mut self.alpha), drain(&mut self.bravo));
        a.unwrap();
        b.unwrap();
    }

    /// Runs set-up commands through RCON (not recorded), then drains both players.
    async fn setup(&mut self, commands: &[String]) {
        for command in commands {
            let answer = self
                .rcon
                .command(command)
                .unwrap_or_else(|e| format!("<{e:#}>"));
            if !answer.is_empty() {
                println!("  {:?} `{command}`: {}", self.server.kind(), answer.trim());
            }
        }
        self.settle().await;
    }

    /// Moves Alpha to `(x + 0.5, -60, z + 0.5)` facing south and Bravo four blocks north of it,
    /// also facing south (the targets of a station are south of Alpha).
    async fn station(&mut self, x: i32, z: i32) {
        let centre = |v: i32| f64::from(v) + 0.5;
        self.setup(&[
            format!("tp Alpha {} {FLOOR} {} 0 0", centre(x), centre(z)),
            format!("tp Bravo {} {FLOOR} {} 0 0", centre(x), centre(z - 4)),
        ])
        .await;
    }

    /// Alpha tells the server it stands on the ground (a vanilla client sends its movement
    /// every tick; the scripted one only when asked).
    async fn ground(&mut self) {
        self.a().look(0.0, 0.0).await.unwrap();
        self.settle().await;
    }

    /// Puts `item` (or nothing) into Alpha's first hotbar slot and selects it (creative only).
    async fn hold(&mut self, item: Option<&str>) {
        // A full stack: a creative slot above the item's maximum is refused.
        let stack = match item {
            Some(name) => {
                let mut stack = stacks::stack(name, 1).unwrap();
                stack.set_count(stack.max_stack_size());
                stack
            }
            None => ItemStack::EMPTY,
        };
        let marks = self.marks();
        let a = self.a();
        a.creative_slot(36, &stack).await.unwrap();
        a.set_carried_item(0).await.unwrap();
        // A row of its own: what holding the item brings (the other player's view of it, a
        // recipe or an advancement it unlocks) is compared too.
        let label = format!("hold {}", item.unwrap_or("nothing"));
        self.end(&label, marks).await;
    }

    fn marks(&self) -> (usize, usize) {
        (self.alpha.mark(), self.bravo.mark())
    }

    /// Records what each player received since `marks` under `label`.
    fn record(&mut self, label: &str, marks: (usize, usize)) {
        for (name, session, mark) in [
            ("Alpha", &self.alpha, marks.0),
            ("Bravo", &self.bravo, marks.1),
        ] {
            let view = step_view(&session.trace().packets, mark, &self.names);
            let blocks = if view.blocks.is_empty() {
                NOTHING.to_owned()
            } else {
                // The chest lid's animation event repeats every tick it stays open, so how
                // many fit before the menu closes is a tick race: a run of one block event
                // counts once (its kind and position still count).
                let mut blocks = view.blocks;
                blocks.dedup_by(|a, b| a == b && a.starts_with("block_event "));
                // The flint and steel's pitch is drawn from each server's own level random.
                for line in &mut blocks {
                    if line.starts_with("sound item.flintandsteel.use ")
                        && let Some(at) = line.find(" pitch ")
                    {
                        line.truncate(at);
                    }
                }
                blocks.join(" | ")
            };
            self.report.put(format!("{label} @{name}"), blocks);
            if !view.menus.is_empty() {
                self.report
                    .put(format!("{label} @{name} menu"), view.menus.join(" | "));
            }
            if !view.light.is_empty() {
                let row = self
                    .report
                    .put(format!("{label} @{name} light"), view.light.join(" | "));
                if self.server.kind() == Kind::Paper {
                    let folded = folded_light(&session.trace().packets, mark).join(" | ");
                    self.report.folded.insert(row, folded);
                }
            }
        }
    }

    /// Ends a step begun at `marks`: drains both players and records.
    async fn end(&mut self, label: &str, marks: (usize, usize)) {
        self.settle().await;
        println!("== {label}");
        self.record(label, marks);
    }

    /// `who` uses its main-hand item on the centre of `face` of `pos`, recorded as `label`.
    async fn place(&mut self, label: &str, who: Who, pos: BlockPos, face: u8) {
        let marks = self.marks();
        let sequence = self.player(who).place_against(pos, face).await.unwrap();
        self.wait_ack(who, sequence).await;
        self.end(label, marks).await;
    }

    /// Alpha uses its main-hand item on `face` of `pos` at `cursor`, recorded as `label`.
    async fn use_on(&mut self, label: &str, pos: BlockPos, face: u8, cursor: [f32; 3]) {
        let marks = self.marks();
        let sequence = self
            .a()
            .use_item_on(InteractionHand::MainHand, pos, face, cursor)
            .await
            .unwrap();
        self.wait_ack(Who::Alpha, sequence).await;
        self.end(label, marks).await;
    }

    /// Waits for the server's `block_changed_ack` of `sequence`: `who`'s use is handled on the
    /// next tick, and a loaded server can take longer than the quiet window to get there (the
    /// action would then be recorded empty on one side).
    async fn wait_ack(&mut self, who: Who, sequence: i32) {
        self.player(who)
            .pump_until(Duration::from_secs(30), &mut |t| {
                t.packets.iter().any(|p| {
                    p.id == cb::BLOCK_CHANGED_ACK
                        && matches!(
                            decode_exact::<BlockChangedAck>(&p.body),
                            Ok(ack) if ack.sequence.0 == sequence
                        )
                })
            })
            .await
            .unwrap();
    }

    /// `who` uses its main-hand item looking along `(yaw, pitch)`, recorded as `label`.
    async fn use_held(&mut self, label: &str, who: Who, (yaw, pitch): (f32, f32)) {
        let marks = self.marks();
        let sequence = self
            .player(who)
            .use_item(InteractionHand::MainHand, yaw, pitch)
            .await
            .unwrap();
        self.wait_ack(who, sequence).await;
        self.end(label, marks).await;
    }

    /// `who` starts digging `pos` (creative and insta-mine break on this alone).
    async fn start_dig(&mut self, label: &str, who: Who, pos: BlockPos, face: u8) {
        let marks = self.marks();
        let sequence = self.player(who).start_dig(pos, face).await.unwrap();
        // Bravo's packets are behind no query of Alpha's: his dig has its own answer.
        if matches!(who, Who::Bravo) {
            self.wait_ack(who, sequence).await;
        }
        self.end(label, marks).await;
    }

    /// Alpha digs `pos` for `hold` of real time, then sends STOP; `after` more of reading
    /// before the step ends (for Paper's delayed destroy).
    async fn dig_for(&mut self, label: &str, pos: BlockPos, hold: Duration, after: Duration) {
        let marks = self.marks();
        let a = self.a();
        a.dig_for(pos, direction::NORTH, hold).await.unwrap();
        a.pump_for(after).await.unwrap();
        self.end(label, marks).await;
    }

    /// Alpha starts digging `pos`, holds for `hold`, then aborts.
    async fn dig_abort(&mut self, label: &str, pos: BlockPos, hold: Duration) {
        let marks = self.marks();
        let a = self.a();
        a.start_dig(pos, direction::NORTH).await.unwrap();
        a.pump_for(hold).await.unwrap();
        a.abort(pos, direction::NORTH).await.unwrap();
        self.end(label, marks).await;
    }

    /// A recorded RCON command: its answer and what both players received.
    async fn rcon_step(&mut self, label: &str, command: &str) {
        let marks = self.marks();
        let answer = self.rcon.command(command).unwrap();
        self.report.put(format!("{label} answer"), answer.trim());
        self.end(label, marks).await;
    }

    /// Closes the menu Alpha has open, if any (Paper opens menus Plank does not have).
    async fn close_menu(&mut self) {
        let open = self.alpha.menu_view().unwrap().open;
        if let Some(window) = open {
            self.alpha.close(window).await.unwrap();
            self.settle().await;
        }
    }
}

/// The face constants by name, for labels.
const FACES: [(u8, &str); 6] = [
    (direction::UP, "top"),
    (direction::DOWN, "bottom"),
    (direction::NORTH, "north"),
    (direction::SOUTH, "south"),
    (direction::WEST, "west"),
    (direction::EAST, "east"),
];

// ---------------------------------------------------------------------------------------------
// The script
// ---------------------------------------------------------------------------------------------

async fn blocks_script(server: &Server) -> Report {
    let mut s = Script::new(server).await;
    s.setup(&["gamemode creative Alpha".to_owned()]).await;

    // ---- Creative breaking (station 0, 0) ------------------------------------------------
    s.station(0, 0).await;
    s.setup(&[
        "setblock 0 -60 3 minecraft:stone".to_owned(),
        "setblock 1 -60 3 minecraft:oak_door[half=lower,facing=north] strict".to_owned(),
        "setblock 1 -59 3 minecraft:oak_door[half=upper,facing=north] strict".to_owned(),
        "setblock -1 -60 3 minecraft:oak_door[half=lower,facing=north] strict".to_owned(),
        "setblock -1 -59 3 minecraft:oak_door[half=upper,facing=north] strict".to_owned(),
        "setblock 2 -60 3 minecraft:red_bed[part=foot,facing=south] strict".to_owned(),
        "setblock 2 -60 4 minecraft:red_bed[part=head,facing=south] strict".to_owned(),
        "setblock 3 -60 3 minecraft:stone".to_owned(),
    ])
    .await;
    s.hold(None).await;
    s.start_dig(
        "creative break stone",
        Who::Alpha,
        p(0, FLOOR, 3),
        direction::NORTH,
    )
    .await;
    s.start_dig(
        "creative break door, lower half (S8)",
        Who::Alpha,
        p(1, FLOOR, 3),
        direction::NORTH,
    )
    .await;
    s.start_dig(
        "creative break door, upper half (S8)",
        Who::Alpha,
        p(-1, FLOOR + 1, 3),
        direction::NORTH,
    )
    .await;
    s.start_dig(
        "creative break bed foot",
        Who::Alpha,
        p(2, FLOOR, 3),
        direction::NORTH,
    )
    .await;
    s.hold(Some("diamond_sword")).await;
    s.start_dig(
        "creative break with a sword (refused)",
        Who::Alpha,
        p(3, FLOOR, 3),
        direction::NORTH,
    )
    .await;

    // ---- Survival breaking (station 7, 0) ------------------------------------------------
    s.station(7, 0).await;
    {
        let a = s.a();
        a.creative_slot(36, &ItemStack::EMPTY).await.unwrap();
        a.creative_slot(37, &stacks::stack("diamond_pickaxe", 1).unwrap())
            .await
            .unwrap();
        a.creative_slot(38, &stacks::stack("shears", 1).unwrap())
            .await
            .unwrap();
        a.set_carried_item(0).await.unwrap();
    }
    s.setup(&[
        "setblock 4 -60 3 minecraft:stone".to_owned(),
        "setblock 5 -60 3 minecraft:torch".to_owned(),
        "setblock 6 -60 3 minecraft:short_grass".to_owned(),
        "setblock 7 -60 3 minecraft:stone".to_owned(),
        "setblock 8 -60 3 minecraft:stone".to_owned(),
        "setblock 9 -60 3 minecraft:stone".to_owned(),
        "setblock 10 -60 3 minecraft:obsidian".to_owned(),
        "setblock 11 -60 3 minecraft:bedrock".to_owned(),
        "setblock 6 -60 5 minecraft:oak_door[half=lower,facing=north] strict".to_owned(),
        "setblock 6 -59 5 minecraft:oak_door[half=upper,facing=north] strict".to_owned(),
        "gamemode survival Alpha".to_owned(),
    ])
    .await;
    s.start_dig(
        "survival insta-mine torch (S3)",
        Who::Alpha,
        p(5, FLOOR, 3),
        direction::NORTH,
    )
    .await;
    s.a().set_carried_item(2).await.unwrap();
    s.settle().await;
    s.start_dig(
        "survival insta-mine short grass with shears",
        Who::Alpha,
        p(6, FLOOR, 3),
        direction::NORTH,
    )
    .await;
    s.a().set_carried_item(0).await.unwrap();
    s.settle().await;
    // Stone by hand: 150 ticks of wall time to 1.0, STOP accepted from 0.7 (5.25 s). First
    // with no movement packet since the teleport: Paper digs at ground speed (as in spike
    // S3; its server tick lands the player after the confirmation), and so does Plank (the
    // confirmation keeps the ground state).
    s.dig_for(
        "survival stone by hand right after a teleport, STOP at 5.6 s",
        p(4, FLOOR, 3),
        Duration::from_millis(5600),
        Duration::ZERO,
    )
    .await;
    // On the ground again (a vanilla client reports it), and time for any delayed destroy.
    s.ground().await;
    s.a().pump_for(Duration::from_secs(3)).await.unwrap();
    s.settle().await;
    s.dig_for(
        "survival stone by hand, STOP at 5.6 s (S3)",
        p(7, FLOOR, 3),
        Duration::from_millis(5600),
        Duration::ZERO,
    )
    .await;
    s.dig_for(
        "survival stone by hand, STOP at 4.0 s, delayed destroy (S3)",
        p(8, FLOOR, 3),
        Duration::from_millis(4000),
        Duration::from_millis(4500),
    )
    .await;
    s.a().set_carried_item(1).await.unwrap();
    s.settle().await;
    s.dig_for(
        "survival stone with a diamond pickaxe",
        p(9, FLOOR, 3),
        Duration::from_millis(600),
        Duration::ZERO,
    )
    .await;
    // Obsidian with a diamond pickaxe: 188 ticks; stages every ~0.94 s.
    s.dig_abort(
        "survival obsidian aborted after 2.3 s",
        p(10, FLOOR, 3),
        Duration::from_millis(2300),
    )
    .await;
    s.a().set_carried_item(0).await.unwrap();
    s.settle().await;
    s.dig_abort(
        "survival bedrock aborted after 1 s",
        p(11, FLOOR, 3),
        Duration::from_millis(1000),
    )
    .await;
    s.start_dig(
        "survival START out of range",
        Who::Alpha,
        p(7, FLOOR - 1, 9),
        direction::UP,
    )
    .await;
    s.dig_for(
        "survival door by hand, STOP at 3.6 s",
        p(6, FLOOR, 5),
        Duration::from_millis(3600),
        Duration::ZERO,
    )
    .await;
    s.setup(&[
        "setblock 5 -60 5 minecraft:diamond_ore".to_owned(),
        "setblock 7 -60 5 minecraft:infested_stone".to_owned(),
        "setblock 8 -60 5 minecraft:stone".to_owned(),
        "setblock 9 -60 5 minecraft:stone".to_owned(),
    ])
    .await;
    s.a().set_carried_item(1).await.unwrap();
    s.settle().await;
    // The ore's orbs are thrown at random and pulled to Alpha, five blocks away: on some runs
    // one arrives before the step ends. A wall between them (the dig needs no line of sight)
    // keeps them out of reach; it goes with the orbs after the step.
    s.setup(&["fill 3 -60 4 8 -58 4 minecraft:barrier".to_owned()])
        .await;
    // Diamond ore drops 3-7 experience: always at least one orb on Paper.
    s.dig_for(
        "survival diamond ore with a diamond pickaxe (experience)",
        p(5, FLOOR, 5),
        Duration::from_millis(700),
        Duration::ZERO,
    )
    .await;
    s.setup(&[
        "kill @e[type=minecraft:experience_orb]".to_owned(),
        "fill 3 -60 4 8 -58 4 minecraft:air".to_owned(),
    ])
    .await;
    // Haste V doubles the speed on both servers (75 ticks, STOP accepted from 2.63 s), so the
    // STOP at 3.0 s is accepted and breaks the stone right away on Paper and Plank alike.
    s.setup(&["effect give Alpha minecraft:haste 60 4 true".to_owned()])
        .await;
    s.a().set_carried_item(0).await.unwrap();
    s.settle().await;
    s.dig_for(
        "survival stone by hand with Haste V, STOP at 3.0 s",
        p(8, FLOOR, 5),
        Duration::from_millis(3000),
        Duration::from_millis(5000),
    )
    .await;
    // The cobblestone dropped by the previous break lies one block away: Paper merges the next
    // drop into it when its merge check falls inside the step (timing), Plank has no item
    // merging yet (M10). Removing it keeps the row about breaking.
    s.setup(&[
        "effect clear Alpha".to_owned(),
        "kill @e[type=minecraft:item]".to_owned(),
        "give Alpha minecraft:diamond_pickaxe[minecraft:enchantments={\"minecraft:efficiency\":5}]"
            .to_owned(),
    ])
    .await;
    s.dig_for(
        "survival stone with an Efficiency V diamond pickaxe",
        p(9, FLOOR, 5),
        Duration::from_millis(200),
        Duration::ZERO,
    )
    .await;
    {
        // Paper's spam limiter: more than eight use_item_on in 300 ms are dropped before the
        // acknowledgement.
        s.a().set_carried_item(3).await.unwrap();
        // A tick among the ten would give a second acknowledgement. So the game ticks once a
        // second here, and the ten leave in one write early in such a second: after the
        // acknowledgement of an earlier use, which a tick sends, and after the limiter's
        // window has passed again.
        s.setup(&["tick rate 1".to_owned()]).await;
        let sequence = s
            .a()
            .use_item(InteractionHand::MainHand, 0.0, 0.0)
            .await
            .unwrap();
        s.wait_ack(Who::Alpha, sequence).await;
        s.a().pump_for(LIMITER_PASSED).await.unwrap();
        let marks = s.marks();
        // The server acknowledges the highest sequence it let through. These are far above
        // the session's own, which nothing here reads back.
        let burst: Vec<UseItemOn> = (0..10)
            .map(|i| UseItemOn {
                hand: InteractionHand::MainHand,
                hit: BlockHitResult {
                    pos: p(10, FLOOR - 1, 5),
                    face: direction::UP,
                    cursor: face_centre(direction::UP),
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(BURST_SEQUENCE + i),
            })
            .collect();
        s.a().send_batch(&burst).await.unwrap();
        s.end("ten use_item_on in a burst (limiter)", marks).await;
        s.setup(&["tick rate 20".to_owned()]).await;
    }
    // Last, with no stone left next to it: Paper's silverfish would hide in a neighbouring
    // stone block (with mob griefing on) and come out of it in a later step.
    s.a().set_carried_item(1).await.unwrap();
    s.settle().await;
    s.dig_for(
        "survival infested stone with a diamond pickaxe (silverfish)",
        p(7, FLOOR, 5),
        Duration::from_millis(300),
        Duration::ZERO,
    )
    .await;
    s.setup(&["kill @e[type=minecraft:silverfish]".to_owned()])
        .await;
    s.setup(&["gamemode creative Alpha".to_owned()]).await;

    // ---- Placement on every face, players in the way (station 14, 0) ----------------------
    s.station(14, 0).await;
    s.setup(&["setblock 15 -58 3 minecraft:stone".to_owned()])
        .await;
    s.hold(Some("stone")).await;
    s.place(
        "place stone on the floor (S1)",
        Who::Alpha,
        p(13, FLOOR - 1, 3),
        direction::UP,
    )
    .await;
    for (face, name) in FACES {
        s.place(
            &format!("place stone against the {name} face"),
            Who::Alpha,
            p(15, FLOOR + 2, 3),
            face,
        )
        .await;
    }
    s.place(
        "place stone where the placer stands (obstructed)",
        Who::Alpha,
        p(14, FLOOR - 1, 0),
        direction::UP,
    )
    .await;
    s.place(
        "place stone where another player stands (obstructed)",
        Who::Alpha,
        p(14, FLOOR - 1, -4),
        direction::UP,
    )
    .await;

    // ---- Slabs, stairs (station 0, 10) -----------------------------------------------------
    s.station(0, 10).await;
    s.setup(&[
        "setblock 0 -60 13 minecraft:stone".to_owned(),
        "setblock 1 -61 13 minecraft:water".to_owned(),
    ])
    .await;
    s.hold(Some("oak_slab")).await;
    s.place(
        "slab on a top face (bottom slab)",
        Who::Alpha,
        p(-1, FLOOR - 1, 12),
        direction::UP,
    )
    .await;
    s.use_on(
        "slab on the top of a bottom slab (merge)",
        p(-1, FLOOR, 12),
        direction::UP,
        [0.5, 0.5, 0.5],
    )
    .await;
    s.use_on(
        "slab on the upper half of a side face (top slab)",
        p(0, FLOOR, 13),
        direction::WEST,
        [0.0, 0.75, 0.5],
    )
    .await;
    s.place(
        "slab into water (waterlogged)",
        Who::Alpha,
        p(1, FLOOR - 2, 13),
        direction::UP,
    )
    .await;
    s.hold(Some("oak_stairs")).await;
    for (yaw, facing, x, z) in [
        (0.0, "south", 2, 13),
        (-90.0, "east", 2, 14),
        (180.0, "north", 3, 12),
        (90.0, "west", 3, 14),
    ] {
        s.a().look(yaw, 30.0).await.unwrap();
        s.settle().await;
        s.place(
            &format!("stairs looking {facing}"),
            Who::Alpha,
            p(x, FLOOR - 1, z),
            direction::UP,
        )
        .await;
    }
    s.a().look(0.0, 0.0).await.unwrap();
    s.settle().await;

    // ---- Logs, torches, candles, skulls, replacing grass (station 7, 10) ------------------
    s.station(7, 10).await;
    s.setup(&[
        "setblock 6 -60 13 minecraft:stone".to_owned(),
        "setblock 9 -60 13 minecraft:stone".to_owned(),
        "setblock 10 -60 14 minecraft:short_grass".to_owned(),
    ])
    .await;
    s.hold(Some("oak_log")).await;
    s.place(
        "log on a top face (axis y)",
        Who::Alpha,
        p(7, FLOOR - 1, 12),
        direction::UP,
    )
    .await;
    s.place(
        "log on an east face (axis x)",
        Who::Alpha,
        p(6, FLOOR, 13),
        direction::EAST,
    )
    .await;
    s.place(
        "log on a south face (axis z)",
        Who::Alpha,
        p(6, FLOOR, 13),
        direction::SOUTH,
    )
    .await;
    s.hold(Some("torch")).await;
    s.place(
        "torch on the floor",
        Who::Alpha,
        p(8, FLOOR - 1, 12),
        direction::UP,
    )
    .await;
    s.place(
        "torch on a wall",
        Who::Alpha,
        p(9, FLOOR, 13),
        direction::NORTH,
    )
    .await;
    s.hold(Some("candle")).await;
    s.place(
        "candle on the floor",
        Who::Alpha,
        p(10, FLOOR - 1, 12),
        direction::UP,
    )
    .await;
    s.use_on(
        "candle on a candle (two candles)",
        p(10, FLOOR, 12),
        direction::UP,
        [0.5, 0.375, 0.5],
    )
    .await;
    s.hold(Some("skeleton_skull")).await;
    s.a().look(30.0, 30.0).await.unwrap();
    s.settle().await;
    s.place(
        "skull on the floor looking at yaw 30",
        Who::Alpha,
        p(8, FLOOR - 1, 14),
        direction::UP,
    )
    .await;
    s.a().look(0.0, 0.0).await.unwrap();
    s.hold(Some("stone")).await;
    s.use_on(
        "stone into short grass (replaced)",
        p(10, FLOOR, 14),
        direction::UP,
        [0.5, 0.8125, 0.5],
    )
    .await;

    // ---- Signs (station 14, 10) ------------------------------------------------------------
    s.station(14, 10).await;
    s.setup(&["setblock 14 -60 13 minecraft:stone".to_owned()])
        .await;
    s.hold(Some("oak_sign")).await;
    let sign = p(14, FLOOR, 12);
    s.place(
        "wall sign on a north face (S1)",
        Who::Alpha,
        p(14, FLOOR, 13),
        direction::NORTH,
    )
    .await;
    let marks = s.marks();
    s.a()
        .sign_update(sign, true, ["Hello", "Plank", "", "M7"])
        .await
        .unwrap();
    s.end("sign text from the placer", marks).await;
    let marks = s.marks();
    s.player(Who::Bravo)
        .sign_update(sign, true, ["Bravo", "was", "here", ""])
        .await
        .unwrap();
    s.end("sign text from another player (refused)", marks)
        .await;
    s.hold(Some("red_dye")).await;
    s.use_on(
        "red dye on the sign",
        sign,
        direction::NORTH,
        [0.5, 0.5, 0.875],
    )
    .await;
    s.hold(Some("oak_sign")).await;
    s.a().look(30.0, 30.0).await.unwrap();
    s.settle().await;
    s.place(
        "standing sign looking at yaw 30",
        Who::Alpha,
        p(16, FLOOR - 1, 12),
        direction::UP,
    )
    .await;
    s.a().look(0.0, 0.0).await.unwrap();
    s.hold(None).await;
    s.start_dig(
        "creative break the wall sign",
        Who::Alpha,
        sign,
        direction::NORTH,
    )
    .await;

    // ---- Doors, beds, fences (station 0, 20) -----------------------------------------------
    s.station(0, 20).await;
    s.hold(Some("oak_door")).await;
    s.place("door", Who::Alpha, p(-1, FLOOR - 1, 22), direction::UP)
        .await;
    s.place(
        "door beside a door (hinge from the neighbour)",
        Who::Alpha,
        p(0, FLOOR - 1, 22),
        direction::UP,
    )
    .await;
    s.hold(Some("red_bed")).await;
    s.place("bed", Who::Alpha, p(2, FLOOR - 1, 22), direction::UP)
        .await;
    s.hold(None).await;
    s.use_on(
        "open a door by hand",
        p(-1, FLOOR, 22),
        direction::NORTH,
        [0.5, 0.5, 0.0],
    )
    .await;
    s.hold(Some("oak_fence")).await;
    s.place("fence", Who::Alpha, p(-1, FLOOR - 1, 24), direction::UP)
        .await;
    s.place(
        "fence beside a fence (connected)",
        Who::Alpha,
        p(0, FLOOR - 1, 24),
        direction::UP,
    )
    .await;
    s.hold(Some("candle")).await;
    s.place(
        "candle on a fence post (centre support)",
        Who::Alpha,
        p(-1, FLOOR, 24),
        direction::UP,
    )
    .await;

    // ---- Chests, panes, walls, glowstone (station 7, 20) ------------------------------------
    s.station(7, 20).await;
    s.setup(&[
        "setblock 9 -60 22 minecraft:stone".to_owned(),
        "setblock 9 -60 24 minecraft:stone".to_owned(),
    ])
    .await;
    s.hold(Some("chest")).await;
    s.place("chest", Who::Alpha, p(6, FLOOR - 1, 22), direction::UP)
        .await;
    s.place(
        "chest beside a chest (double chest)",
        Who::Alpha,
        p(7, FLOOR - 1, 22),
        direction::UP,
    )
    .await;
    s.hold(Some("glass_pane")).await;
    s.place(
        "pane beside a block (connected)",
        Who::Alpha,
        p(10, FLOOR - 1, 22),
        direction::UP,
    )
    .await;
    s.hold(Some("cobblestone_wall")).await;
    s.place(
        "wall beside a block (connected)",
        Who::Alpha,
        p(10, FLOOR - 1, 24),
        direction::UP,
    )
    .await;
    s.hold(Some("glowstone")).await;
    s.place(
        "glowstone in an interior chunk (no light_update)",
        Who::Alpha,
        p(8, FLOOR - 1, 24),
        direction::UP,
    )
    .await;
    // Packed ice in 26.3 takes the glass sound type (26.4 gave it its own set): the place
    // sound Bravo hears and the break level event are the glass ones.
    s.hold(Some("packed_ice")).await;
    s.place(
        "packed ice (the 26.3 glass place sound)",
        Who::Alpha,
        p(11, FLOOR - 1, 22),
        direction::UP,
    )
    .await;
    s.start_dig(
        "break packed ice (the 26.3 glass break event)",
        Who::Alpha,
        p(11, FLOOR, 22),
        direction::NORTH,
    )
    .await;

    // ---- Redstone, scheduled ticks, mobs (station 14, 20) -----------------------------------
    s.station(14, 20).await;
    s.setup(&[
        "setblock 13 -60 22 minecraft:redstone_block".to_owned(),
        "setblock 16 -60 24 minecraft:redstone_lamp".to_owned(),
        "setblock 13 -59 24 minecraft:stone".to_owned(),
    ])
    .await;
    s.hold(Some("redstone_lamp")).await;
    s.place(
        "lamp beside a redstone block (redstone at placement)",
        Who::Alpha,
        p(14, FLOOR - 1, 22),
        direction::UP,
    )
    .await;
    s.hold(Some("redstone_block")).await;
    s.place(
        "redstone block beside a lamp (neighbour update)",
        Who::Alpha,
        p(15, FLOOR - 1, 24),
        direction::UP,
    )
    .await;
    s.hold(Some("sand")).await;
    {
        // Paper schedules the fall two ticks later; read on so the landing is in the step.
        let marks = s.marks();
        s.a()
            .place_against(p(13, FLOOR + 1, 24), direction::EAST)
            .await
            .unwrap();
        s.a().pump_for(Duration::from_secs(2)).await.unwrap();
        s.end("sand beside a floating block (scheduled tick)", marks)
            .await;
    }
    s.setup(&["summon minecraft:pig 15.5 -60 25.5 {NoAI:1b,Silent:1b}".to_owned()])
        .await;
    s.hold(Some("stone")).await;
    s.place(
        "stone where a mob stands (only players obstruct)",
        Who::Alpha,
        p(15, FLOOR - 1, 25),
        direction::UP,
    )
    .await;
    s.setup(&["kill @e[type=minecraft:pig]".to_owned()]).await;

    // ---- The off hand, lily pads, game modes, below the world (station 0, 30) ------------
    s.station(0, 30).await;
    s.setup(&["setblock 0 -61 31 minecraft:water".to_owned()])
        .await;
    s.hold(Some("stone")).await;
    s.use_on(
        "under the bedrock (below the world)",
        p(0, -64, 30),
        direction::DOWN,
        [0.5, 0.0, 0.5],
    )
    .await;
    {
        // The vanilla client tries the main hand (empty: nothing happens) before the off hand.
        let a = s.a();
        a.creative_slot(45, &stacks::stack("stone", 64).unwrap())
            .await
            .unwrap();
        s.settle().await;
        let marks = s.marks();
        let target = p(2, FLOOR - 1, 33);
        let cursor = face_centre(direction::UP);
        // The server acknowledges once a tick, with the highest sequence: the second use
        // waits for the first one's acknowledgement, or whether a tick falls between the two,
        // and with it one acknowledgement or two, is chance.
        let sequence = s
            .a()
            .use_item_on(InteractionHand::MainHand, target, direction::UP, cursor)
            .await
            .unwrap();
        s.wait_ack(Who::Alpha, sequence).await;
        let sequence = s
            .a()
            .use_item_on(InteractionHand::OffHand, target, direction::UP, cursor)
            .await
            .unwrap();
        s.wait_ack(Who::Alpha, sequence).await;
        s.end("place with the off hand", marks).await;
        s.a().creative_slot(45, &ItemStack::EMPTY).await.unwrap();
        s.settle().await;
    }
    {
        // The client's ray ignores water and hits the dirt below (PASS for a lily pad), then
        // the item's own use traces the water from the eyes at yaw 0, pitch 62.5.
        s.hold(Some("lily_pad")).await;
        let marks = s.marks();
        let sequence = s
            .a()
            .use_item_on(
                InteractionHand::MainHand,
                p(0, FLOOR - 2, 31),
                direction::UP,
                [0.5, 1.0, 0.69],
            )
            .await
            .unwrap();
        s.wait_ack(Who::Alpha, sequence).await;
        let sequence = s
            .a()
            .use_item(InteractionHand::MainHand, 0.0, 62.5)
            .await
            .unwrap();
        s.wait_ack(Who::Alpha, sequence).await;
        s.end("lily pad on water (use_item)", marks).await;
    }
    s.hold(Some("stone")).await;
    s.setup(&["gamemode spectator Alpha".to_owned()]).await;
    s.place(
        "spectator uses a block",
        Who::Alpha,
        p(-1, FLOOR - 1, 33),
        direction::UP,
    )
    .await;
    s.start_dig(
        "spectator starts digging",
        Who::Alpha,
        p(-1, FLOOR - 1, 34),
        direction::UP,
    )
    .await;
    s.setup(&[
        "gamemode adventure Alpha".to_owned(),
        "clear Alpha".to_owned(),
        "give Alpha minecraft:stone 4".to_owned(),
    ])
    .await;
    s.place(
        "adventure places stone (refused)",
        Who::Alpha,
        p(1, FLOOR - 1, 32),
        direction::UP,
    )
    .await;
    s.setup(&[
        "clear Alpha".to_owned(),
        "give Alpha minecraft:stone[minecraft:can_place_on={blocks:\"minecraft:grass_block\"}] 4"
            .to_owned(),
    ])
    .await;
    s.place(
        "adventure places stone with can_place_on grass",
        Who::Alpha,
        p(2, FLOOR - 1, 32),
        direction::UP,
    )
    .await;
    s.setup(&[
        "gamemode creative Alpha".to_owned(),
        "clear Alpha".to_owned(),
    ])
    .await;

    // ---- Build limit (S2) --------------------------------------------------------------------
    s.setup(&[
        "setblock 0 319 32 minecraft:stone".to_owned(),
        "tp Alpha 0.5 317 30.5 0 0".to_owned(),
    ])
    .await;
    s.hold(Some("stone")).await;
    s.place(
        "top face of a block at y 319 (S2)",
        Who::Alpha,
        p(0, 319, 32),
        direction::UP,
    )
    .await;
    s.place(
        "south face of a block at y 319 (allowed)",
        Who::Alpha,
        p(0, 319, 32),
        direction::SOUTH,
    )
    .await;
    s.place(
        "bottom face of a block above the world (y 320)",
        Who::Alpha,
        p(1, 320, 32),
        direction::DOWN,
    )
    .await;

    // ---- Spawn protection: Bravo is not an operator (station 20, 0) -----------------------
    s.setup(&[
        "tp Alpha 14.5 -60 0.5 0 0".to_owned(),
        "tp Bravo 20.5 -60 0.5 0 0".to_owned(),
        "give Bravo minecraft:stone 4".to_owned(),
    ])
    .await;
    s.player(Who::Bravo).set_carried_item(0).await.unwrap();
    s.settle().await;
    s.place(
        "non-operator places inside spawn protection",
        Who::Bravo,
        p(20, FLOOR - 1, 2),
        direction::UP,
    )
    .await;
    s.start_dig(
        "non-operator digs inside spawn protection",
        Who::Bravo,
        p(20, FLOOR - 1, 3),
        direction::UP,
    )
    .await;

    // The protected square ends at x 24: a click on the outward side of a block at x 25,
    // which is free, puts its cell into the square.
    s.setup(&[
        "setblock 25 -60 0 minecraft:stone".to_owned(),
        // A light beside the cell, so that both servers hold the light of these chunks
        // whether or not a fire was there for a moment.
        "setblock 24 -60 1 minecraft:glowstone".to_owned(),
        // A refused pour resends the whole inventory: it holds only what these rows give.
        "clear Bravo".to_owned(),
        "tp Bravo 23.5 -60 0.5 -90 37".to_owned(),
    ])
    .await;
    for item in ["stone", "flint_and_steel", "water_bucket"] {
        s.setup(&[format!(
            "item replace entity Bravo weapon.mainhand with minecraft:{item}"
        )])
        .await;
        s.place(
            &format!("non-operator uses {item} next to spawn protection"),
            Who::Bravo,
            p(25, FLOOR, 0),
            direction::WEST,
        )
        .await;
        if item == "water_bucket" {
            s.use_held(
                "non-operator pours next to spawn protection",
                Who::Bravo,
                (-90.0, 37.0),
            )
            .await;
        }
        s.rcon_step(
            &format!("the protected cell after {item}"),
            "execute if block 24 -60 0 minecraft:air",
        )
        .await;
    }

    // ---- Menus (station 0, 30) ----------------------------------------------------------
    // The furnace and the loot-table chest (seeded, so both servers roll the same contents)
    // open their menus on both servers. Last of the inventory steps: Paper's menus advance
    // the window-0 state id (the off-hand slot follows every full send, spike S4). The loot
    // chest is out of Alpha's pickup reach.
    s.station(0, 30).await;
    s.setup(&[
        "setblock -1 -60 32 minecraft:furnace".to_owned(),
        "setblock 1 -60 34 minecraft:chest{LootTable:\"minecraft:chests/simple_dungeon\",LootTableSeed:42L}"
            .to_owned(),
    ])
    .await;
    s.hold(Some("stone")).await;
    s.place(
        "stone against a furnace (opens its menu)",
        Who::Alpha,
        p(-1, FLOOR, 32),
        direction::UP,
    )
    .await;
    s.close_menu().await;
    s.hold(None).await;
    s.use_on(
        "open a chest with a loot table",
        p(1, FLOOR, 34),
        direction::UP,
        [0.5, 0.875, 0.5],
    )
    .await;
    s.close_menu().await;
    s.start_dig(
        "creative break a chest with a loot table",
        Who::Alpha,
        p(1, FLOOR, 34),
        direction::NORTH,
    )
    .await;
    s.setup(&["kill @e[type=minecraft:item]".to_owned()]).await;
    // Survival breaking by hand (75 ticks to 1.0, STOP accepted from 2.6 s): both servers roll
    // the seeded loot and drop it with the chest. The chest is removed afterwards so the
    // rejoin compares the same world.
    s.setup(&[
        "setblock -1 -60 34 minecraft:chest{LootTable:\"minecraft:chests/simple_dungeon\",LootTableSeed:42L}"
            .to_owned(),
        "gamemode survival Alpha".to_owned(),
    ])
    .await;
    s.dig_for(
        "survival break a chest with a loot table",
        p(-1, FLOOR, 34),
        Duration::from_millis(3000),
        Duration::ZERO,
    )
    .await;
    s.setup(&[
        "gamemode creative Alpha".to_owned(),
        "setblock -1 -60 34 minecraft:air".to_owned(),
        "kill @e[type=minecraft:item]".to_owned(),
    ])
    .await;

    // ---- Shears carve a pumpkin (station 7, 30) -------------------------------------------
    s.station(7, 30).await;
    s.setup(&["setblock 8 -60 33 minecraft:pumpkin".to_owned()])
        .await;
    s.hold(Some("shears")).await;
    s.use_on(
        "shears carve a pumpkin (top face)",
        p(8, FLOOR, 33),
        direction::UP,
        [0.5, 0.5, 0.5],
    )
    .await;
    s.setup(&[
        "setblock 9 -60 33 minecraft:pumpkin".to_owned(),
        "kill @e[type=minecraft:item]".to_owned(),
    ])
    .await;
    s.use_on(
        "shears carve a pumpkin (east face)",
        p(9, FLOOR, 33),
        direction::EAST,
        [0.5, 0.5, 0.5],
    )
    .await;
    s.setup(&["kill @e[type=minecraft:item]".to_owned()]).await;

    // ---- S6: light_update reaches border players only, before the block update --------------
    s.setup(&[
        "tp Alpha 8.5 -60 8.5 0 0".to_owned(),
        "tp Bravo 8.5 -60 4.5 0 0".to_owned(),
    ])
    .await;
    let chunks = current_chunks(s.alpha.trace());
    let border = border_chunks(&chunks);
    let east = border
        .iter()
        .filter(|&&(_, z)| z == 0)
        .max_by_key(|&&(x, _)| x)
        .copied()
        .unwrap();
    s.report.put(
        "S6 Alpha's chunks",
        format!(
            "{} chunks, {} on the border, east border chunk {east:?}",
            chunks.len(),
            border.len()
        ),
    );
    // One tick a second for the light steps: Paper's light thread hands over each changed
    // section on its own, and at twenty ticks a second a slow host now and then broadcasts
    // between two of them. A second is far more than it needs for all of them.
    s.setup(&["tick rate 1".to_owned()]).await;
    s.rcon_step(
        "light: glowstone in an interior chunk (rcon)",
        "setblock 40 -60 8 minecraft:glowstone",
    )
    .await;
    let bx = east.0 * 16 + 8;
    let marks = s.marks();
    s.rcon_step(
        "light: glowstone in a border chunk (rcon, S6)",
        &format!("setblock {bx} -60 8 minecraft:glowstone"),
    )
    .await;
    let order = light_before_blocks(&s.alpha.trace().packets[marks.0..]);
    s.report.put(
        "light: glowstone in a border chunk, light_update before block_update @Alpha",
        format!("{order:?}"),
    );
    s.rcon_step(
        "light: glowstone in a border chunk removed (rcon)",
        &format!("setblock {bx} -60 8 minecraft:air"),
    )
    .await;
    s.setup(&["tick rate 20".to_owned()]).await;

    // ---- What a rejoining player sees -----------------------------------------------------
    let Script {
        bravo,
        alpha,
        mut report,
        ..
    } = s;
    bravo.disconnect().await.unwrap();
    let mut alpha = alpha;
    drain(&mut alpha).await.unwrap();
    let mut rejoined = join_while(server.addr(), "Bravo", &mut alpha).await;
    read_until_quiet(
        &mut rejoined,
        JOIN_QUIET,
        Duration::from_secs(30),
        is_signal_or_chunk,
    )
    .await
    .unwrap();
    let views = chunk_views(rejoined.trace(), OVERWORLD_SECTIONS).unwrap();
    report.put("rejoin: chunks sent", format!("{}", views.len()));
    let mut world = World::default();
    for x in -1..=1 {
        for z in -1..=2 {
            world.chunks.insert((x, z), views.get(&(x, z)).cloned());
        }
    }
    for chunk in [(2, 0), (east.0, 0)] {
        world.chunks.insert(chunk, views.get(&chunk).cloned());
    }
    rejoined.disconnect().await.unwrap();
    alpha.disconnect().await.unwrap();
    report.world = Some(world);
    report
}

/// The Paper side of a `world light` row (the Plank side lists the differences).
const PAPER_LIGHT: &str = "Paper's light";

/// The chunks of the touched area as Bravo saw them after rejoining.
#[derive(Debug, Default)]
struct World {
    chunks: BTreeMap<(i32, i32), Option<ChunkView>>,
}

/// The `world ...` rows: per chunk, every block whose state differs, block entities whose
/// update tag differs, and the light differences ([`diff_light`]).
fn world_rows(paper: &World, plank: &World) -> Vec<Row> {
    let mut out = Vec::new();
    for (pos, paper_view) in &paper.chunks {
        let plank_view = plank.chunks.get(pos).and_then(Option::as_ref);
        let (Some(a), Some(b)) = (paper_view.as_ref(), plank_view) else {
            out.push(Row {
                label: format!("world chunk {pos:?}"),
                paper: paper_view.is_some().to_string(),
                plank: plank_view.is_some().to_string(),
            });
            continue;
        };
        for (section, (sa, sb)) in a.sections.iter().zip(&b.sections).enumerate() {
            for (index, (&ba, &bb)) in sa.blocks.iter().zip(&sb.blocks).enumerate() {
                if ba == bb {
                    continue;
                }
                let local = i32::try_from(index).unwrap();
                let block = p(
                    a.x * 16 + (local & 15),
                    -64 + i32::try_from(section).unwrap() * 16 + (local >> 8),
                    a.z * 16 + ((local >> 4) & 15),
                );
                out.push(Row {
                    label: format!("world {}", pos_text(block)),
                    paper: state_name(i32::try_from(ba).unwrap()),
                    plank: state_name(i32::try_from(bb).unwrap()),
                });
            }
        }
        let keys: BTreeSet<&(u8, i16)> = a
            .block_entities
            .keys()
            .chain(b.block_entities.keys())
            .collect();
        for key in keys {
            let text = |view: &ChunkView| {
                view.block_entities.get(key).map_or_else(
                    || NOTHING.to_owned(),
                    |entity| {
                        format!(
                            "#{} {}",
                            entity.kind,
                            entity.data.as_ref().map_or_else(|| "-".to_owned(), canon)
                        )
                    },
                )
            };
            let (ta, tb) = (text(a), text(b));
            if ta != tb {
                let (x, z) = (i32::from(key.0 >> 4), i32::from(key.0 & 15));
                out.push(Row {
                    label: format!(
                        "world block entity {}",
                        pos_text(p(a.x * 16 + x, i32::from(key.1), a.z * 16 + z))
                    ),
                    paper: ta,
                    plank: tb,
                });
            }
        }
        let mut light = Vec::new();
        diff_light(&a.light, &b.light, &mut light);
        if !light.is_empty() {
            out.push(Row {
                label: format!("world light {pos:?}"),
                paper: PAPER_LIGHT.to_owned(),
                plank: light.join("; "),
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Known differences
// ---------------------------------------------------------------------------------------------

/// Paper and Plank differences of [`blocks_differential`] (see the module docs).
const KNOWN_BLOCKS: &[Known] = &[
    // ---- Experience and infested blocks (design §5) ------------------------------------------
    // The silverfish itself matches Paper since M11c1; only the observer's packet order differs:
    // Paper sends the crack clear and the break particles when the block breaks and the
    // silverfish at its tracker pass, Plank drains the silverfish spawn before the tick's
    // world-event packets.
    Known {
        label: "survival infested stone with a diamond pickaxe (silverfish) @Bravo",
        paper: Expect::Has(
            "destruction Alpha (7, -60, 5) cleared | level_event 2001 (7, -60, 5) infested_stone | \
             add_entity e1 silverfish",
        ),
        plank: Expect::Has(
            "add_entity e1 silverfish at (7, -60, 5) data 0 | entity_data e1 {9: Float(8.0)} | \
             entity_event e1 20 | destruction Alpha (7, -60, 5) cleared | level_event 2001",
        ),
        why: "the silverfish spawn reaches the observer before the break's world-event packets",
    },
    // ---- Light timing (design §5, D35) -------------------------------------------------------
    Known {
        label: "light: glowstone in a border chunk, light_update before block_update @Alpha",
        paper: Expect::Is("Some(true)"),
        plank: Expect::Is("Some(false)"),
        why: "Plank relights once per tick after the block changes, so light_update follows \
              the block update by one tick; Paper sends it before the block update when its \
              light engine ran in time (S6; the content is compared and equal)",
    },
];

/// The rows of a broken loot-table chest, whose drops [`canonical_merges`] rewrites.
const LOOT_CHEST_BREAKS: [&str; 2] = [
    "creative break a chest with a loot table",
    "survival break a chest with a loot table",
];

/// The dropped items of a broken container merge by chance: each item entity gets a random
/// velocity, so which ones come to touch, and therefore merge, differs between two runs of one
/// server. A merge shows as a later `entity_data` of an item already listed (its new count)
/// and a `remove` of the other. Both are taken out, after every spawn and its first stack
/// stayed compared in order; what they leave is added as one line with the total count of each
/// item over the item entities not removed (a merged one's count is in the survivor's), so a
/// lost or doubled item still shows. Pickups (`take`) stay as they are.
fn canonical_merges(row: &str) -> String {
    let mut items: BTreeSet<&str> = BTreeSet::new();
    // Each item entity's latest stack.
    let mut stacks: BTreeMap<&str, (u32, &str)> = BTreeMap::new();
    let mut kept: Vec<String> = Vec::new();
    for part in row.split(" | ") {
        if let Some((id, kind)) = part
            .strip_prefix("add_entity ")
            .and_then(|rest| rest.split_once(' '))
            && kind.starts_with("item ")
        {
            items.insert(id);
        }
        if let Some((id, stack)) = item_stack(part)
            && items.contains(id)
        {
            if stacks.insert(id, stack).is_some() {
                continue;
            }
        } else if let Some(removed) = part
            .strip_prefix("remove [")
            .and_then(|rest| rest.strip_suffix(']'))
        {
            let (gone, others): (Vec<&str>, Vec<&str>) =
                removed.split(", ").partition(|id| items.contains(id));
            // A picked-up item leaves with its stack; a merged one gave it to another.
            for id in gone {
                stacks.remove(id);
            }
            if !others.is_empty() {
                kept.push(format!("remove [{}]", others.join(", ")));
            }
            continue;
        }
        kept.push(part.to_owned());
    }
    let mut totals: BTreeMap<&str, u32> = BTreeMap::new();
    for (count, item) in stacks.into_values() {
        *totals.entry(item).or_default() += count;
    }
    if !totals.is_empty() {
        let totals: Vec<String> = totals
            .into_iter()
            .map(|(item, count)| format!("{count} {item}"))
            .collect();
        kept.push(format!("items left: {}", totals.join(", ")));
    }
    kept.join(" | ")
}

/// The entity and the `(count, item)` of an item stack line `entity_data eN {8: <count> <item>}`.
fn item_stack(part: &str) -> Option<(&str, (u32, &str))> {
    let (id, data) = part.strip_prefix("entity_data ")?.split_once(' ')?;
    let (count, item) = data
        .strip_prefix("{8: ")?
        .strip_suffix('}')?
        .split_once(' ')?;
    Some((id, (count.parse().ok()?, item)))
}

#[test]
fn canonical_merges_keeps_spawns_and_totals() {
    let spawns = "add_entity e1 item at (1, -60, 34) data 0 | entity_data e1 {8: 2 bone} | \
                  add_entity e2 item at (1, -60, 34) data 0 | entity_data e2 {8: 3 bone} | \
                  add_entity e3 item at (1, -60, 34) data 0 | entity_data e3 {8: 1 saddle}";
    let first = format!("{spawns} | entity_data e1 {{8: 5 bone}} | remove [e2]");
    let second = format!("{spawns} | entity_data e2 {{8: 5 bone}} | remove [e1]");
    let none = spawns.to_owned();
    assert_eq!(canonical_merges(&first), canonical_merges(&second));
    assert_eq!(canonical_merges(&first), canonical_merges(&none));
    assert!(canonical_merges(&none).ends_with("items left: 5 bone, 1 saddle"));
    // Another spawn, another stack or a lost item still differs.
    let lost = format!("{spawns} | remove [e2]");
    let grown = format!("{spawns} | entity_data e1 {{8: 6 bone}} | remove [e2]");
    let other = none.replace("1 saddle", "1 apple");
    for wrong in [lost, grown, other] {
        assert_ne!(canonical_merges(&wrong), canonical_merges(&none), "{wrong}");
    }
}

/// The rows whose experience orbs [`canonical_orbs`] rewrites.
const ORE_EXPERIENCE: &str = "survival diamond ore with a diamond pickaxe (experience)";

/// The rows whose silverfish ambient sound [`without_silverfish_ambient`] may drop.
const INFESTED_SILVERFISH: &str = "survival infested stone with a diamond pickaxe (silverfish)";

/// `ExperienceOrb.getExperienceValue`'s vanilla ladder (the amounts here are far below Paper's
/// larger steps).
const ORB_LADDER: [i32; 11] = [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3, 1];

/// The orb values an award of `amount` spawns, in order.
fn ladder_split(mut amount: i32) -> Vec<i32> {
    let mut pieces = Vec::new();
    while amount > 0 {
        let piece = ORB_LADDER
            .iter()
            .copied()
            .find(|&v| amount >= v)
            .unwrap_or(1);
        amount -= piece;
        pieces.push(piece);
    }
    pieces
}

/// An experience orb's id and value in `part` when it is the `entity_data` of one of `orbs`.
fn orb_data(part: &str, orbs: &[String]) -> Option<(String, i32)> {
    let rest = part.strip_prefix("entity_data ")?;
    let (id, data) = rest.split_once(' ')?;
    if !orbs.iter().any(|o| o == id) {
        return None;
    }
    let value = data
        .strip_prefix("{8: Int(")?
        .strip_suffix(")}")?
        .parse()
        .ok()?;
    Some((id.to_owned(), value))
}

/// A row with experience orbs whose values are random (diamond ore: 3 to 7): each run of orb
/// spawns (`add_entity eN experience_orb ...` with its `entity_data eN {8: Int(v)}`) becomes one
/// `experience orbs ...` entry and each run of their later data resends one `experience orb
/// data` entry; the row ends with whether the values are the award ladder's split of their
/// total, the total in 3..=7 and each orb resent once with its value. The packet order around
/// the orbs (after the item, before the block update) is compared as is.
fn canonical_orbs(value: &str) -> String {
    let parts: Vec<&str> = value.split(" | ").collect();
    let orbs: Vec<String> = parts
        .iter()
        .filter_map(|p| {
            let (id, kind) = p.strip_prefix("add_entity ")?.split_once(' ')?;
            kind.starts_with("experience_orb ").then(|| id.to_owned())
        })
        .collect();
    if orbs.is_empty() {
        return value.to_owned();
    }
    let mut out: Vec<String> = Vec::new();
    let mut values: Vec<(String, i32)> = Vec::new();
    let mut resends: Vec<(String, i32)> = Vec::new();
    let mut after_spawn = false;
    for part in &parts {
        if let Some((id, kind)) = part
            .strip_prefix("add_entity ")
            .and_then(|rest| rest.split_once(' '))
            && orbs.iter().any(|o| o == id)
        {
            let entry = format!(
                "experience orbs {}",
                kind.trim_start_matches("experience_orb ")
            );
            if out.last() != Some(&entry) {
                out.push(entry);
            }
            after_spawn = true;
            continue;
        }
        if let Some((id, v)) = orb_data(part, &orbs) {
            if after_spawn && !values.iter().any(|(o, _)| *o == id) {
                values.push((id, v));
            } else {
                resends.push((id, v));
                if out.last().map(String::as_str) != Some("experience orb data") {
                    out.push("experience orb data".to_owned());
                }
            }
            after_spawn = false;
            continue;
        }
        after_spawn = false;
        out.push((*part).to_owned());
    }
    let amounts: Vec<i32> = values.iter().map(|(_, v)| *v).collect();
    let total: i32 = amounts.iter().sum();
    let ladder = amounts == ladder_split(total) && (3..=7).contains(&total);
    out.push(if ladder && resends == values {
        "orbs: the ladder split of 3..=7, resent once each".to_owned()
    } else {
        format!("orbs: values {amounts:?} (total {total}), resends {resends:?}")
    });
    out.join(" | ")
}

#[test]
fn canonical_orbs_hides_the_random_values() {
    let paper = "ack 21 | add_entity e1 item at (5, -60, 5) data 0 | entity_data e1 {8: 1 \
                 minecraft:diamond} | add_entity e2 experience_orb at (5, -60, 5) data 0 | \
                 entity_data e2 {8: Int(3)} | add_entity e3 experience_orb at (5, -60, 5) data 0 \
                 | entity_data e3 {8: Int(1)} | block_update (5, -60, 5) air | entity_data e1 \
                 {8: 1 minecraft:diamond} | entity_data e2 {8: Int(3)} | entity_data e3 {8: \
                 Int(1)} | ack 22";
    let plank = "ack 21 | add_entity e1 item at (5, -60, 5) data 0 | entity_data e1 {8: 1 \
                 minecraft:diamond} | add_entity e2 experience_orb at (5, -60, 5) data 0 | \
                 entity_data e2 {8: Int(7)} | block_update (5, -60, 5) air | entity_data e1 {8: \
                 1 minecraft:diamond} | entity_data e2 {8: Int(7)} | ack 22";
    assert_eq!(canonical_orbs(paper), canonical_orbs(plank));
    assert!(canonical_orbs(paper).ends_with("resent once each"));
    // The order around the orbs still counts, and so do a doubled resend and a wrong split.
    let late = "ack 21 | add_entity e1 item at (5, -60, 5) data 0 | entity_data e1 {8: 1 \
                minecraft:diamond} | block_update (5, -60, 5) air | add_entity e2 experience_orb \
                at (5, -60, 5) data 0 | entity_data e2 {8: Int(7)} | entity_data e1 {8: 1 \
                minecraft:diamond} | entity_data e2 {8: Int(7)} | ack 22";
    assert_ne!(canonical_orbs(late), canonical_orbs(plank));
    let doubled = "add_entity e2 experience_orb at (5, -60, 5) data 0 | entity_data e2 {8: \
                   Int(7)} | entity_data e2 {8: Int(7)} | entity_data e2 {8: Int(7)}";
    assert!(!canonical_orbs(doubled).ends_with("resent once each"));
    let split = "add_entity e2 experience_orb at (5, -60, 5) data 0 | entity_data e2 {8: Int(1)} \
                 | add_entity e3 experience_orb at (5, -60, 5) data 0 | entity_data e3 {8: \
                 Int(3)} | entity_data e2 {8: Int(1)} | entity_data e3 {8: Int(3)}";
    assert!(!canonical_orbs(split).ends_with("resent once each"));
    assert_eq!(canonical_orbs("ack 1"), "ack 1");
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn blocks_differential() {
    log_to_stdout();
    stacks::install();
    // Side by side: the Plank half on its own thread once Paper is up.
    let (paper_report, plank_report) = side_by_side(
        |started| {
            let server = Server::start(Kind::Paper);
            started.now();
            runtime().block_on(blocks_script(&server))
        },
        || {
            let server = Server::start(Kind::Plank);
            runtime().block_on(blocks_script(&server))
        },
    );
    let mut all = rows(&paper_report, &plank_report);
    for row in &mut all {
        if let Some(folded) = paper_report.folded.get(&row.label) {
            let paper = light_as_compared(&row.paper, folded, &row.plank).to_owned();
            if paper != row.paper {
                println!(
                    "{}: Paper's cut light folded, it read {}",
                    row.label, row.paper
                );
                row.paper = paper;
            }
        }
        if row.label.starts_with(INFESTED_SILVERFISH) {
            let (paper, plank) = without_silverfish_ambient(&row.paper, &row.plank);
            row.paper = if paper.is_empty() {
                NOTHING.to_owned()
            } else {
                paper
            };
            row.plank = if plank.is_empty() {
                NOTHING.to_owned()
            } else {
                plank
            };
        }
        if LOOT_CHEST_BREAKS
            .iter()
            .any(|step| row.label.starts_with(step))
        {
            row.paper = canonical_merges(&row.paper);
            row.plank = canonical_merges(&row.plank);
        }
        if row.label.starts_with(ORE_EXPERIENCE) {
            row.paper = canonical_orbs(&row.paper);
            row.plank = canonical_orbs(&row.plank);
        }
    }
    all.extend(world_rows(
        paper_report.world.as_ref().unwrap(),
        plank_report.world.as_ref().unwrap(),
    ));
    for row in &all {
        let mark = if row.paper == row.plank { "  " } else { "!=" };
        println!(
            "{mark} {}\n     Paper: {}\n     Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    compare("blocks_differential", &all, KNOWN_BLOCKS);
}
