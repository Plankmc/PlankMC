//! M12 DL: the nether, the end and the level types on a throwaway Paper 26.3 and on Plank,
//! driven by the same inputs (plan section 5, items 1 to 6).
//!
//! Paper runs with the nether and the end enabled for this suite only
//! ([`PaperProps::with_dimensions`]), so the other suites keep their startup time. The movement
//! tests use `minecraft:flat_all_dimensions`, whose three levels are superflat: the terrain is
//! deterministic on both sides and only the level handling is compared. Every server action is
//! an RCON command or a packet of a test client; what the clients receive is rendered as rows
//! ([`rows`]) and compared row by row.
//!
//! * [`saved_nether_and_end_players_join`]: players Paper saved in the nether and in the end
//!   join Paper and Plank again: `login` (levels, dimension, flags), the first position, the
//!   world spawn packet and the chunks sent.
//! * [`execute_in_and_cross_level_tp`]: `/execute in <dim> run tp`, `/tp` to a player of another
//!   level, relative coordinates under `execute in`, and the answers of the console.
//! * [`death_and_respawn_from_the_nether`]: a death in the nether and the respawn that follows.
//! * [`bed_explodes_in_the_nether_and_the_end`]: using a bed outside the overworld.
//! * [`nether_portal_round_trip`], [`nether_portal_item_crosses`] and
//!   [`end_portal_arrival_and_credits`]: portal travel on `flat_all_dimensions`, with the chunks
//!   around each arrival.
//! * [`a_later_end_exit_reaches_a_far_bed`]: a later exit through the end portal, the bed far
//!   away and its chunks unloaded.
//! * [`portal_refusals_keep_the_wither_and_the_dragon_here`] and
//!   [`item_leaves_the_end_at_the_spawn_height`]: entities that may not use portals stay put,
//!   and a non-player leaving the End arrives at the spawn column's first free height.
//! * [`game_time_is_synchronised_in_every_level`]: the periodic `set_time` of players in two
//!   levels while the game runs, is frozen and sprints.
//! * [`named_clock_from_the_nether_stays_in_the_nether`]: `/time of <clock>` and the
//!   default form act on the source level's clock manager only.
//! * [`dimension_game_time_after_a_nether_stay`]: each level's game time comes from its
//!   own saved counter and ticks there.
//! * [`level_types_differential`]: the level types of `server.properties`: login flags, world
//!   spawn and first position, and for the debug world every chunk in view, exactly.
//! * [`flat_generator_settings_differential`]: a custom flat world from `generator-settings`:
//!   the same spawn and spawn chunk (layers and biome included) on both servers.
//! * [`flat_generator_settings_partial_differential`]: `generator-settings` the flat codec
//!   only partly reads (a bad layer, a height sum past the dimension height, a non-boolean
//!   flag): the same stored generator and spawn on both servers, a chunk the join generates
//!   equal whole, and the spawn chunk equal in contents.
//!
//! Differences this suite found in Plank when it was written, all fixed since: a cross-level
//! `tp` and the portal arrivals sent their rotation flags as vanilla's, not Paper's; the border
//! after a level change was not the level's; an item entity spawned in the overworld reached
//! a player in the nether; a command could change a block in a chunk nothing holds; the debug
//! world's first position and its block entities.
//!
//! KNOWN differences (each pinned, so a change on either side shows):
//!
//! * the normal level's world spawn for seed 1234567890 is y 71 in Plank and the vanilla jar,
//!   and varies in Paper (y 69 and y 73 seen on two machines, always at x 0, z 0). The spawn
//!   search reads the spawn chunk while it is generated: vanilla's chunk is full only once its
//!   neighbours are decorated (their tree reaches the spawn column), and Paper's chunk system
//!   lights chunks without their neighbours, so the column depends on which neighbours its
//!   worker threads have decorated by then ([`level_types_differential`]);
//! * an item entity leaving the nether portal lands at (1.5, 4, 0.5) in Paper and
//!   (0.5, 4, 2.5) in Plank: the exit position of a non-player traveller
//!   ([`nether_portal_item_crosses`]);
//! * on the return trip Plank sends an absolute `position` (the client's stale move after the
//!   `tp` into the portal, put back) before the `respawn`: Plank loads a portal's destination
//!   chunks asynchronously and the player stays in its level for those ticks, where Paper
//!   loads them at once and the player is gone before the move arrives
//!   ([`nether_portal_round_trip`]);
//! * ties between two equally close portals are not exercised.
//!
//! The fortress both sides generate in the flat nether next to the portal arrival has a lava
//! well in its castle entrance, at (53, 59, 18) in chunk [3, 1], whose lava tick is scheduled
//! with no delay when the piece is placed. On either server the chunk packet may leave before
//! or after that first tick (the chunk becomes ticking and is sent independently), so
//! [`nether_portal_round_trip`] takes the arrival chunks while the game is frozen, then lets
//! it run and waits on each side for the falling lava below the well. The flow's block
//! changes reach a player in the nether at each side's own pace, so a step that shows block
//! updates there keeps only those of the block it placed
//! ([`execute_in_and_cross_level_tp`]).
//!
//! The block a command places in another level is checked through the `block_update` its
//! viewers receive (Plank has no `/data`).
//!
//! A step that moves a player to another level waits until that player holds the chunks
//! around its arrival ([`arrival_ready`]) before the next command, reading every player
//! meanwhile so none misses its keep-alives: a block command right after a level change
//! would otherwise race the chunk loads ("That position is not loaded").
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_dimensions::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Each test is one linear script.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::panic::Location;
use std::path::Path;
use std::time::Duration;

use plank_anvil::nbt_file::read_gzip_nbt;
use plank_config::PlankConfig;
use plank_net::RconSettings;
use plank_protocol::packets::play::{
    AddEntity, BlockUpdate, Explode, GameEvent, InitializeBorder, InteractionHand, PlayerPosition,
    Respawn, SectionBlocksUpdate, SetDefaultSpawnPosition, SetTime,
};
use plank_protocol::types::direction;
use plank_testkit::client::{Captured, JoinTrace, Session, decode};
use plank_testkit::compare::{self, OVERWORLD_SECTIONS};
use plank_testkit::fixtures::copy_tree;
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch, with_dimensions,
};
use plank_testkit::interaction::face_centre;
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_types::BlockPos;

// Paper never serves less than 3 chunks (it sends 3 for 2), so the tests stay above that.
const VIEW_DISTANCE: u8 = 4;
const FLAT_ALL: &str = "minecraft:flat_all_dimensions";
/// No packet a row shows for this long means an action's packets are complete.
const QUIET: Duration = Duration::from_millis(900);
/// The longest one drain reads (a level change streams a whole view of chunks).
const MAX: Duration = Duration::from_secs(60);
const NETHER: &str = "minecraft:the_nether";
const END: &str = "minecraft:the_end";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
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

fn paper_props(level_type: &str) -> PaperProps {
    PaperProps {
        level_type: level_type.to_owned(),
        ..PaperProps::flat(VIEW_DISTANCE)
    }
    .with_dimensions()
}

fn plank_launch(world: &TempWorld, level_type: &str) -> plank_server::LaunchConfig {
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    // Both levels on, as `paper_props` keeps them on Paper's side.
    let mut config = with_dimensions(reference_world(world.path()));
    level_type.clone_into(&mut config.level_type);
    // `paper_props` leaves `generate-structures` at Paper's default (on), so Plank's world
    // stores it on as well.
    config.generate_structures = true;
    let mut launch =
        launch_config_with(world, settings, config, None, PlankConfig::default()).unwrap();
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: THROWAWAY_RCON_PASSWORD.to_owned(),
    });
    launch
}

impl Server {
    /// A server on a new world of `level_type`, or on a copy of `world` when given.
    fn start(kind: Kind, level_type: &str, world: Option<&Path>) -> Self {
        match kind {
            Kind::Paper => {
                let scratch = tempfile::tempdir().unwrap();
                let dir = world.map_or_else(|| scratch.path().join("new"), Path::to_path_buf);
                let paper = ThrowawayPaper::start(&dir, &paper_props(level_type)).unwrap();
                println!("Paper build: {}", paper.build());
                Self::Paper(paper)
            }
            Kind::Plank => {
                let temp = TempWorld::empty().unwrap();
                if let Some(world) = world {
                    std::fs::remove_dir(temp.path()).unwrap();
                    copy_tree(world, temp.path()).unwrap();
                }
                let launch = plank_launch(&temp, level_type);
                Self::Plank(start_plank_launch(temp, launch).unwrap())
            }
        }
    }

    /// A server on a new `flat` world whose settings come from `generator_settings` (Paper
    /// through `server.properties`, Plank through its world configuration). Flight is allowed:
    /// an empty layer list leaves no floor, and the client that does not move would be kicked
    /// for floating when its join takes 80 ticks.
    fn start_flat(kind: Kind, generator_settings: &str) -> Self {
        match kind {
            Kind::Paper => {
                let scratch = tempfile::tempdir().unwrap();
                let dir = scratch.path().join("new");
                let props = paper_props("minecraft:flat")
                    .with("generator-settings", generator_settings)
                    .with("allow-flight", "true");
                let paper = ThrowawayPaper::start(&dir, &props).unwrap();
                println!("Paper build: {}", paper.build());
                Self::Paper(paper)
            }
            Kind::Plank => {
                let temp = TempWorld::empty().unwrap();
                let mut launch = plank_launch(&temp, "minecraft:flat");
                generator_settings.clone_into(&mut launch.world.generator_settings);
                launch.settings.allow_flight = true;
                Self::Plank(start_plank_launch(temp, launch).unwrap())
            }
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

    /// The rules both servers need for a quiet comparison, set in every level.
    ///
    /// Paper keeps game rules per world (`/gamerule` sets the rules of the source's level,
    /// the overworld for the console), while vanilla and Plank share one set across the
    /// levels. Set from the console alone, the nether and the end of Paper kept their default
    /// rules: endermen spawned in the flat end (Plank spawns no mobs yet), one that died next
    /// to the ender dragon's podium dropped its ender pearl, and the item entity appeared next
    /// to a player in the end in some runs. `mob_griefing` is off for Paper's dragon (Plank has
    /// none until M12b): it breaks the exit podium's torches, which `CraftBukkit` drops.
    fn quiet_rules(&self) {
        let mut rcon = self.connect();
        for level in ["minecraft:overworld", NETHER, END] {
            for rule in [
                "spawn_mobs false",
                "spawn_monsters false",
                "mob_drops false",
                "mob_griefing false",
                "respawn_radius 0",
            ] {
                rcon.command(&format!("execute in {level} run gamerule {rule}"))
                    .unwrap();
            }
        }
    }
}

/// Runs `half` for Paper and for Plank at the same time and returns `(paper, plank)`.
fn on_both<T: Send>(half: impl Fn(Kind) -> T + Sync) -> (T, T) {
    let half = &half;
    std::thread::scope(|scope| {
        let spawn = |kind: Kind| {
            std::thread::Builder::new()
                .name(format!("{kind:?}"))
                .spawn_scoped(scope, move || half(kind))
                .unwrap()
        };
        let plank = spawn(Kind::Plank);
        let paper = spawn(Kind::Paper);
        match (paper.join(), plank.join()) {
            (Ok(paper), Ok(plank)) => (paper, plank),
            (Err(panic), _) | (_, Err(panic)) => std::panic::resume_unwind(panic),
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------------------------

/// Packets a row shows. Everything else (chunks, time, keep-alives, entities) is left out.
const SHOWN: &[&str] = &[
    "respawn",
    "player_position",
    "game_event",
    "set_default_spawn_position",
    "initialize_border",
    "explode",
    "player_combat_kill",
    "player_abilities",
    "set_experience",
    "set_health",
];

/// The packet's name without the `minecraft:` namespace.
fn short_name(packet: &Captured) -> &'static str {
    let name = packet.name();
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// One shown packet as a line.
fn row(packet: &Captured) -> String {
    match short_name(packet) {
        "respawn" => {
            let r: Respawn = decode(packet).unwrap();
            let s = &r.spawn;
            format!(
                "respawn {} type {} seed {} mode {} prev {:?} debug {} flat {} death {:?} \
                 cooldown {} sea {} keep {}",
                s.dimension,
                s.dimension_type.0,
                s.hashed_seed,
                s.game_mode.0,
                s.previous_game_mode,
                s.is_debug,
                s.is_flat,
                s.last_death_location,
                s.portal_cooldown.0,
                s.sea_level.0,
                r.data_to_keep
            )
        }
        "player_position" => {
            let p: PlayerPosition = decode(packet).unwrap();
            format!(
                "position {} {} {} yaw {} pitch {} relative {}",
                p.x, p.y, p.z, p.yaw, p.pitch, p.relative
            )
        }
        "game_event" => {
            let e: GameEvent = decode(packet).unwrap();
            format!("game_event {} {}", e.event, e.param)
        }
        "set_default_spawn_position" => {
            let s: SetDefaultSpawnPosition = decode(packet).unwrap();
            format!(
                "default_spawn {} {:?} yaw {} pitch {}",
                s.dimension, s.pos, s.yaw, s.pitch
            )
        }
        "initialize_border" => {
            let b: InitializeBorder = decode(packet).unwrap();
            format!(
                "border center {} {} size {} -> {} lerp {} max {} warn {} {}",
                b.center_x,
                b.center_z,
                b.old_size,
                b.new_size,
                b.lerp_time.0,
                b.absolute_max_size.0,
                b.warning_blocks.0,
                b.warning_time.0
            )
        }
        // The destroyed blocks are random, so only the explosion itself is compared.
        "explode" => {
            let e: Explode = decode(packet).unwrap();
            format!(
                "explode at ({}, {}, {}) r {} sound {}",
                e.center.x, e.center.y, e.center.z, e.radius, e.play_sound
            )
        }
        "block_update" => {
            let b: BlockUpdate = decode(packet).unwrap();
            format!(
                "block_update {} {} {} {}",
                b.pos.x, b.pos.y, b.pos.z, b.state.0
            )
        }
        "add_entity" => {
            let e: AddEntity = decode(packet).unwrap();
            format!(
                "add_entity type {} at {} {} {}",
                e.entity_type.0, e.x, e.y, e.z
            )
        }
        other => other.to_owned(),
    }
}

/// The registry id of the item entity type: the only entity the rows show. Paper also
/// generates animals and monsters with its chunks, which is the mob work of a later milestone.
fn item_entity_type() -> i32 {
    plank_data::entities::entity_type_id("minecraft:item")
        .map(i32::from)
        .expect("the item entity type")
}

/// The rows of the packets received at or after `from`, plus the `extra` packets by name
/// (`block_update`), and the item entities that appeared.
fn rows_with(trace: &JoinTrace, from: usize, extra: &[&str]) -> Vec<String> {
    let item = item_entity_type();
    trace.packets[from..]
        .iter()
        .filter(|p| p.state == plank_protocol::State::Play)
        .filter(|p| {
            let name = short_name(p);
            SHOWN.contains(&name)
                || extra.contains(&name)
                || (name == "add_entity"
                    && decode::<AddEntity>(p).is_ok_and(|e| e.entity_type.0 == item))
        })
        .map(row)
        .collect()
}

/// Where the player first stands and the world spawn it was told: Paper repeats the level info
/// (border, weather, spawn) after the join teleport, which is not what a join decides.
fn first_rows(trace: &JoinTrace) -> Vec<String> {
    let all = rows(trace, 0);
    ["position ", "default_spawn "]
        .iter()
        .filter_map(|p| all.iter().find(|r| r.starts_with(p)).cloned())
        .collect()
}

/// [`rows_with`] without extra packets.
fn rows(trace: &JoinTrace, from: usize) -> Vec<String> {
    rows_with(trace, from, &[])
}

/// The longest wait for a player's arrival in another level and for its chunks.
const ARRIVAL: Duration = Duration::from_secs(60);

/// The index of the first `respawn` (a level change) at or after `mark`.
fn respawn_since(session: &Session, mark: usize) -> Option<usize> {
    session.trace().packets[mark..]
        .iter()
        .position(|p| short_name(p) == "respawn")
        .map(|at| mark + at)
}

/// Whether the client holds the chunks around where it arrived after the first `respawn` at
/// or after `mark`: both servers send a chunk only once it is fully loaded, so a block command
/// there no longer answers "That position is not loaded". True without a level change, or
/// when the arrival position is relative.
fn arrival_ready(session: &Session, mark: usize) -> bool {
    let Some(from) = respawn_since(session, mark) else {
        return true;
    };
    let packets = &session.trace().packets[from..];
    let Some(position) = packets
        .iter()
        .find(|p| short_name(p) == "player_position")
        .and_then(|p| decode::<PlayerPosition>(p).ok())
    else {
        return false;
    };
    // X and Z relative flags.
    if position.relative & 0b101 != 0 {
        return true;
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "positions inside the world"
    )]
    let (cx, cz) = (
        (position.x.floor() as i32).div_euclid(16),
        (position.z.floor() as i32).div_euclid(16),
    );
    let trace = JoinTrace {
        packets: packets.to_vec(),
        ..JoinTrace::default()
    };
    let received = plank_testkit::client::chunk_positions(&trace);
    view_chunks((cx, cz))
        .iter()
        .all(|chunk| received.contains(chunk))
}

/// The players of a scenario: each name with its client.
type Players<'a> = [(&'a str, Session)];

/// Reads every player's packets in turn (so none of them misses its keep-alives) until `done`
/// holds or `timeout` passed; whether `done` held.
async fn pump_all_until(
    players: &mut Players<'_>,
    timeout: Duration,
    done: &dyn Fn(&Players<'_>) -> bool,
) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if done(players) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        for (_, session) in players.iter_mut() {
            session.pump_for(Duration::from_millis(50)).await.unwrap();
        }
    }
}

/// The chunks vanilla's tracking view covers around `center` at [`VIEW_DISTANCE`].
fn view_chunks(center: (i32, i32)) -> Vec<(i32, i32)> {
    let radius = i64::from(VIEW_DISTANCE);
    let axis = |d: i32| (i64::from(d).abs() - 2).max(0);
    let reach = i32::from(VIEW_DISTANCE) + 1;
    (-reach..=reach)
        .flat_map(|dx| (-reach..=reach).map(move |dz| (dx, dz)))
        .filter(|(dx, dz)| {
            let x = axis(*dx);
            let z = axis(*dz);
            x * x + z * z < radius * radius
        })
        .map(|(dx, dz)| (center.0 + dx, center.1 + dz))
        .collect()
}

/// Joins are complete once the client holds every chunk of its view around the first
/// position: chunk sending is paced and a fixed quiet window can end while the server is slow.
async fn wait_join_view(session: &mut Session) {
    let deadline = std::time::Instant::now() + ARRIVAL;
    loop {
        let received = session.chunk_positions();
        if let Ok(position) = compare::first_position(session.trace()) {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "positions inside the world"
            )]
            let center = (
                (position.x.floor() as i32).div_euclid(16),
                (position.z.floor() as i32).div_euclid(16),
            );
            if view_chunks(center)
                .iter()
                .all(|chunk| received.contains(chunk))
            {
                return;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "only {} chunks arrived within {ARRIVAL:?}",
            received.len()
        );
        session.pump_for(Duration::from_millis(50)).await.unwrap();
    }
}

/// The packets received since `mark`, counted by name and the most frequent first: what kept
/// a drain from getting quiet.
fn noisy(session: &Session, mark: usize) -> String {
    let mut counts = BTreeMap::<&str, usize>::new();
    for packet in &session.trace().packets[mark..] {
        *counts.entry(packet.name()).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    format!("{counts:?}")
}

/// Whether a drain waits for `packet`: what a row can show, and the chunk stream.
///
/// Everything else is an exception because it never stops on either server: the mobs that the
/// worlds generate keep moving, and the nether's lava keeps flowing and relighting.
fn awaited(packet: &Captured) -> bool {
    let name = short_name(packet);
    SHOWN.contains(&name)
        || matches!(name, "level_chunk_with_light" | "system_chat")
        || (name == "add_entity"
            && decode::<AddEntity>(packet).is_ok_and(|e| e.entity_type.0 == item_entity_type()))
}

/// Reads until no packet a drain waits for ([`awaited`]) arrived for [`QUIET`]; fails, naming
/// the calling line, when that does not happen within [`MAX`].
#[track_caller]
fn settle(session: &mut Session) -> impl Future<Output = ()> + '_ {
    settle_step(session, Location::caller().to_string())
}

/// [`settle`] for the step `step`.
async fn settle_step(session: &mut Session, step: String) {
    let mark = session.mark();
    let quiet = session
        .pump_until_signal_quiet(QUIET, MAX, &mut |p| awaited(p))
        .await
        .unwrap();
    assert!(
        quiet,
        "{step}: not quiet within {MAX:?}: {}",
        noisy(session, mark)
    );
}

/// Presses the death screen's (or the credits') respawn button and reads until the client
/// holds the chunks around its arrival and the packets are quiet.
async fn respawn_button(players: &mut Players<'_>, step: &str) {
    let mark = players[0].1.mark();
    players[0]
        .1
        .press_respawn(ARRIVAL)
        .await
        .unwrap_or_else(|e| panic!("{step}: {e}"));
    let ready = pump_all_until(players, ARRIVAL, &|players| {
        arrival_ready(&players[0].1, mark)
    })
    .await;
    assert!(ready, "{step}: the chunks around the arrival never came");
    settle_step(&mut players[0].1, step.to_owned()).await;
}

/// Puts the first player into the end portal with `command` and reads until the credits are
/// shown, after which the server waits for the client's respawn request.
async fn leave_to_credits(rcon: &mut Rcon, command: &str, players: &mut Players<'_>) {
    let mark = players[0].1.mark();
    rcon.command(command).unwrap();
    let shown = pump_all_until(players, ARRIVAL, &|players| {
        players[0].1.trace().packets[mark..]
            .iter()
            .any(|p| short_name(p) == "game_event" && row(p).starts_with("game_event 4 "))
    })
    .await;
    assert!(shown, "`{command}`: no credits within {ARRIVAL:?}");
    settle(&mut players[0].1).await;
}

/// Compares what two runs recorded and fails listing every difference.
fn assert_same(paper: &[(String, String)], plank: &[(String, String)]) {
    let out = differences(paper, plank);
    assert!(out.is_empty(), "Paper and Plank differ:{out}");
}

/// What two runs recorded, as text listing every difference (empty when they are equal).
fn differences(paper: &[(String, String)], plank: &[(String, String)]) -> String {
    let paper: BTreeMap<&str, &str> = paper
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let plank: BTreeMap<&str, &str> = plank
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut out = String::new();
    for key in paper.keys().chain(plank.keys()).collect::<BTreeSet<_>>() {
        let (a, b) = (paper.get(key), plank.get(key));
        if a != b {
            let _ = write!(
                out,
                "\n[{key}]\n  paper: {}\n  plank: {}",
                a.map_or("<none>", |s| *s).replace('\n', "\n         "),
                b.map_or("<none>", |s| *s).replace('\n', "\n         ")
            );
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// 1. Saved nether and end players
// ---------------------------------------------------------------------------------------------

/// A saved player of the nether and one of the end join again, on Paper and on Plank.
#[test]
fn saved_nether_and_end_players_join() {
    // Pass 1: Paper saves the two players in their levels.
    let scratch = tempfile::tempdir().unwrap();
    let paper = ThrowawayPaper::start(&scratch.path().join("new"), &paper_props(FLAT_ALL)).unwrap();
    let players = [
        (
            "DimNether",
            "execute in minecraft:the_nether run tp DimNether 24.5 100.0 24.5",
        ),
        (
            "DimEnd",
            "execute in minecraft:the_end run tp DimEnd 100.5 80.0 0.5",
        ),
    ];
    for (name, command) in players {
        paper.rcon("gamerule respawn_radius 0").unwrap();
        runtime().block_on(async {
            let mut session = Session::join(paper.addr(), name).await.unwrap();
            session.wait_ready().await.unwrap();
            paper.rcon(&format!("gamemode creative {name}")).unwrap();
            let mark = session.mark();
            paper.rcon(command).unwrap();
            let mut one = [(name, session)];
            let arrived = pump_all_until(&mut one, ARRIVAL, &|players| {
                respawn_since(&players[0].1, mark).is_some()
            })
            .await;
            assert!(arrived, "{name} never travelled with `{command}`");
            let ready = pump_all_until(&mut one, ARRIVAL, &|players| {
                arrival_ready(&players[0].1, mark)
            })
            .await;
            assert!(ready, "{name}: the chunks around its arrival never came");
            let [(_, mut session)] = one;
            settle(&mut session).await;
            session.disconnect().await.unwrap();
        });
    }
    let captured = scratch.path().join("captured");
    paper.stop_and_copy_world(&captured).unwrap();
    for (name, _) in players {
        let file = captured
            .join("players/data")
            .join(format!("{}.dat", plank_types::offline_uuid(name)));
        let saved = read_gzip_nbt(&file).unwrap().expect("the player file");
        assert!(
            saved
                .string("Dimension")
                .is_some_and(|d| d == NETHER || d == END),
            "{name} was not saved outside the overworld: {:?}",
            saved.string("Dimension")
        );
    }

    // Pass 2: both servers open the saved world and the players join.
    let (paper, plank) = on_both(|kind| {
        let server = Server::start(kind, FLAT_ALL, Some(&captured));
        let mut out = Vec::new();
        for (name, _) in players {
            let trace = runtime().block_on(async {
                let mut session = Session::join(server.addr(), name).await.unwrap();
                session.wait_ready().await.unwrap();
                wait_join_view(&mut session).await;
                settle(&mut session).await;
                session.disconnect().await.unwrap()
            });
            let login = compare::first_login(&trace).unwrap();
            out.push((
                format!("{name} login"),
                format!(
                    "levels {:?}\ndimension {} type {}\nflat {} debug {} sea {} mode {}\ncooldown {}",
                    login.levels,
                    login.spawn.dimension,
                    login.spawn.dimension_type.0,
                    login.spawn.is_flat,
                    login.spawn.is_debug,
                    login.spawn.sea_level.0,
                    login.spawn.game_mode.0,
                    login.spawn.portal_cooldown.0
                ),
            ));
            out.push((format!("{name} rows"), first_rows(&trace).join("\n")));
            out.push((
                format!("{name} chunks"),
                format!("{:?}", plank_testkit::client::chunk_positions(&trace)),
            ));
        }
        out
    });
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    assert_same(&paper, &plank);
}

// ---------------------------------------------------------------------------------------------
// 4. execute in and cross-level tp
// ---------------------------------------------------------------------------------------------

/// One scripted step of a player scenario: console commands, then what the clients see.
async fn step(
    rcon: &mut Rcon,
    label: &str,
    command: &str,
    players: &mut [(&str, Session)],
    out: &mut Vec<(String, String)>,
) {
    step_many(rcon, label, &[command], players, out).await;
}

/// Like [`step`] with several commands sent back to back, before anything settles.
async fn step_many(
    rcon: &mut Rcon,
    label: &str,
    commands: &[&str],
    players: &mut [(&str, Session)],
    out: &mut Vec<(String, String)>,
) {
    step_showing(rcon, label, commands, &[], players, out).await;
}

/// Like [`step_many`], the rows also showing the `extra` packets by name ([`rows_with`]).
async fn step_showing(
    rcon: &mut Rcon,
    label: &str,
    commands: &[&str],
    extra: &[&str],
    players: &mut [(&str, Session)],
    out: &mut Vec<(String, String)>,
) {
    step_inner(rcon, label, commands, extra, Until::Nothing, players, out).await;
}

/// Like [`step`] for a command that sends `traveller` through a portal: the rows start
/// settling once its `respawn` arrived. A portal waits its delay and its destination chunks
/// first, which can take longer than [`QUIET`], so the next step does not race the arrival.
async fn step_travel(
    rcon: &mut Rcon,
    label: &str,
    command: &str,
    traveller: &str,
    players: &mut [(&str, Session)],
    out: &mut Vec<(String, String)>,
) {
    let until = Until::Travel(traveller);
    step_inner(rcon, label, &[command], &[], until, players, out).await;
}

/// Like [`step`] for a command that makes an item appear for `watcher`, possibly in another
/// level: the rows start settling once `watcher` received the item's `add_entity`.
async fn step_item(
    rcon: &mut Rcon,
    label: &str,
    command: &str,
    watcher: &str,
    players: &mut [(&str, Session)],
    out: &mut Vec<(String, String)>,
) {
    let until = Until::Item(watcher);
    step_inner(rcon, label, &[command], &[], until, players, out).await;
}

/// What a step waits for before it settles.
#[derive(Clone, Copy)]
enum Until<'a> {
    /// The commands' answers only.
    Nothing,
    /// The named player's level change.
    Travel(&'a str),
    /// The named player receiving an item entity.
    Item(&'a str),
}

/// Sends `commands`, waits for what `until` names and for every player
/// that changed level to hold the chunks around its arrival ([`arrival_ready`]), reading all
/// players meanwhile, then settles each player and records its rows.
async fn step_inner(
    rcon: &mut Rcon,
    label: &str,
    commands: &[&str],
    extra: &[&str],
    until: Until<'_>,
    players: &mut [(&str, Session)],
    out: &mut Vec<(String, String)>,
) {
    let marks: Vec<usize> = players.iter().map(|(_, s)| s.mark()).collect();
    let replies: Vec<String> = commands
        .iter()
        .map(|c| rcon.command(c).unwrap().trim().to_owned())
        .collect();
    out.push((
        format!("{label} reply"),
        replies.join(
            "
",
        ),
    ));
    if let Until::Item(watcher) = until {
        let item = format!("add_entity type {} ", item_entity_type());
        let arrived = pump_all_until(players, ARRIVAL, &|players| {
            players.iter().zip(&marks).any(|((name, session), mark)| {
                *name == watcher
                    && session.trace().packets[*mark..]
                        .iter()
                        .any(|p| short_name(p) == "add_entity" && row(p).starts_with(&item))
            })
        })
        .await;
        assert!(arrived, "{label}: {watcher} never received the item");
    }
    if let Until::Travel(traveller) = until {
        let arrived = pump_all_until(players, ARRIVAL, &|players| {
            players.iter().zip(&marks).any(|((name, session), mark)| {
                *name == traveller && respawn_since(session, *mark).is_some()
            })
        })
        .await;
        assert!(arrived, "{label}: {traveller} never travelled");
    }
    let ready = pump_all_until(players, ARRIVAL, &|players| {
        players
            .iter()
            .zip(&marks)
            .all(|((_, session), mark)| arrival_ready(session, *mark))
    })
    .await;
    assert!(ready, "{label}: the chunks around an arrival never came");
    for ((name, session), mark) in players.iter_mut().zip(marks) {
        settle_step(session, format!("{label} {name}")).await;
        out.push((
            format!("{label} {name}"),
            rows_with(session.trace(), mark, extra).join(
                "
",
            ),
        ));
    }
}

/// `/execute in`, relative coordinates under it, cross-level `/tp` and the console's answers.
#[test]
fn execute_in_and_cross_level_tp() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut players = vec![
                (
                    "Alpha",
                    Session::join(server.addr(), "Alpha").await.unwrap(),
                ),
                ("Beta", Session::join(server.addr(), "Beta").await.unwrap()),
            ];
            for (_, session) in &mut players {
                session.wait_ready().await.unwrap();
            }
            rcon.command("gamemode creative Alpha").unwrap();
            rcon.command("gamemode creative Beta").unwrap();
            for (_, session) in &mut players {
                settle(session).await;
            }
            for (label, command) in [
                (
                    "1 alpha to the nether",
                    "execute in minecraft:the_nether run tp Alpha 5.5 100.0 5.5",
                ),
                (
                    "1b setblock in the nether",
                    "execute in minecraft:the_nether run setblock 1 100 1 minecraft:stone",
                ),
                (
                    "1c setblock in a level nobody is in",
                    "execute in minecraft:the_end run setblock 500 80 500 minecraft:stone",
                ),
                (
                    "2 beta to the end",
                    "execute in minecraft:the_end run tp Beta 10.5 80.0 10.5",
                ),
                ("3 alpha to beta across levels", "tp Alpha Beta"),
                (
                    "4 beta to the overworld",
                    "execute in minecraft:overworld run tp Beta 0.5 100.0 0.5",
                ),
                (
                    "6 unknown dimension",
                    "execute in minecraft:nowhere run say hello",
                ),
                (
                    "7 relative position under execute in",
                    "execute in minecraft:the_nether run tp Alpha ~ ~ ~",
                ),
                ("8 beta to alpha across levels", "tp Beta Alpha"),
                (
                    "9 the same level",
                    "execute in minecraft:the_nether run tp Alpha 1.5 101.0 1.5",
                ),
            ] {
                // The block placed in the nether reaches Alpha, who stands there.
                let extra: &[&str] = if label.starts_with("1b") {
                    &["block_update"]
                } else {
                    &[]
                };
                step_showing(&mut rcon, label, &[command], extra, &mut players, &mut out).await;
                if label.starts_with("1b") {
                    // Only the placed block: the fortress well's lava next to the arrival
                    // flows down at its own pace on each side (see the module
                    // documentation), so its updates fall into whichever step is running.
                    for (key, rows) in &mut out {
                        if key.starts_with("1b") && !key.ends_with(" reply") {
                            *rows = rows
                                .lines()
                                .filter(|row| {
                                    !row.starts_with("block_update ")
                                        || row.starts_with("block_update 1 100 1 ")
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                        }
                    }
                }
            }
            for (_, session) in players {
                session.disconnect().await.unwrap();
            }
        });
        out
    };
    let (paper, plank) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    assert_same(&paper, &plank);
}

/// The game times of the first `count` `set_time` packets without clocks `session` gets from
/// now on.
async fn next_game_times(players: &mut Players<'_>, count: usize) -> Vec<Vec<i64>> {
    let marks: Vec<usize> = players.iter().map(|(_, session)| session.mark()).collect();
    let times = |players: &Players<'_>| -> Vec<Vec<i64>> {
        players
            .iter()
            .zip(&marks)
            .map(|((_, session), mark)| {
                session.trace().packets[*mark..]
                    .iter()
                    .filter(|p| short_name(p) == "set_time")
                    .map(|p| decode::<SetTime>(p).unwrap())
                    .filter(|packet| packet.clocks.is_empty())
                    .map(|packet| packet.game_time)
                    .take(count)
                    .collect()
            })
            .collect()
    };
    let all = pump_all_until(players, Duration::from_secs(30), &|players| {
        times(players).iter().all(|t| t.len() == count)
    })
    .await;
    assert!(all, "only {:?} game times arrived in 30 s", times(players));
    times(players)
}

/// Both servers send the game time every 20 server ticks to every player in every level,
/// without clocks; while frozen they repeat it once a second; a sprint goes on counting.
#[test]
fn game_time_is_synchronised_in_every_level() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut players = vec![
                (
                    "Alpha",
                    Session::join(server.addr(), "Alpha").await.unwrap(),
                ),
                ("Beta", Session::join(server.addr(), "Beta").await.unwrap()),
            ];
            for (_, session) in &mut players {
                session.wait_ready().await.unwrap();
            }
            rcon.command("gamemode creative Beta").unwrap();
            rcon.command("execute in minecraft:the_nether run tp Beta 5.5 100.0 5.5")
                .unwrap();
            for (_, session) in &mut players {
                settle(session).await;
            }
            for (label, before, command, count) in [
                ("running", None, None, 6),
                ("frozen", Some("tick freeze"), None, 4),
                (
                    "sprinting",
                    Some("tick unfreeze"),
                    Some("tick sprint 400"),
                    10,
                ),
            ] {
                // What was sent before the change is read before the count starts.
                if let Some(before) = before {
                    rcon.command(before).unwrap();
                }
                pump_all_until(&mut players, Duration::from_millis(500), &|_| false).await;
                if let Some(command) = command {
                    rcon.command(command).unwrap();
                }
                let started = std::time::Instant::now();
                let times = next_game_times(&mut players, count).await;
                let seconds = started.elapsed().as_secs_f64();
                println!("{kind:?} {label}: {times:?} in {seconds:.1} s");
                for ((name, _), times) in players.iter().zip(&times) {
                    let steps: Vec<i64> = times.windows(2).map(|w| w[1] - w[0]).collect();
                    out.push((format!("{label} {name} steps"), format!("{steps:?}")));
                }
                // A stopped game time says nothing about the server ticks in between: four
                // packets take at least three seconds.
                if label == "frozen" {
                    out.push((
                        "frozen: one a second".to_owned(),
                        (seconds > 2.9 && seconds < 8.0).to_string(),
                    ));
                }
            }
            for (_, session) in players {
                session.disconnect().await.unwrap();
            }
        });
        out
    };
    let (paper, plank) = on_both(run);
    assert_same(&paper, &plank);
    let value = |key: &str| {
        let row = paper.iter().find(|(label, _)| label == key);
        row.map(|(_, value)| value.as_str())
    };
    assert_eq!(value("running Alpha steps"), Some("[20, 20, 20, 20, 20]"));
    assert_eq!(value("running Beta steps"), Some("[20, 20, 20, 20, 20]"));
    assert_eq!(value("frozen Beta steps"), Some("[0, 0, 0]"));
    assert_eq!(value("frozen: one a second"), Some("true"));
}

/// Paper's named clocks live in the source level's clock manager (its default
/// `time.affects-all-worlds: false`): setting `minecraft:overworld` from the nether moves
/// the nether manager's clock only, and the default form from the end sets the end
/// manager's `the_end` clock. Frozen, so the answers are exact on both servers.
#[test]
fn named_clock_from_the_nether_stays_in_the_nether() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        let mut rcon = server.connect();
        let mut out = Vec::new();
        for (label, command) in [
            ("freeze", "tick freeze"),
            (
                "overworld set",
                "execute in minecraft:overworld run time of minecraft:overworld set 1000",
            ),
            (
                "nether set",
                "execute in minecraft:the_nether run time of minecraft:overworld set 6000",
            ),
            (
                "nether query",
                "execute in minecraft:the_nether run time of minecraft:overworld query time",
            ),
            (
                "overworld query",
                "execute in minecraft:overworld run time of minecraft:overworld query time",
            ),
            (
                "overworld end clock set",
                "execute in minecraft:overworld run time of minecraft:the_end set 7",
            ),
            (
                "end default set",
                "execute in minecraft:the_end run time set 50",
            ),
            (
                "end query",
                "execute in minecraft:the_end run time of minecraft:the_end query time",
            ),
            (
                "overworld end query",
                "execute in minecraft:overworld run time of minecraft:the_end query time",
            ),
        ] {
            out.push((
                label.to_owned(),
                rcon.command(command).unwrap().trim().to_owned(),
            ));
        }
        out
    };
    let (paper, plank) = on_both(run);
    assert_same(&paper, &plank);
    let value = |key: &str| {
        paper
            .iter()
            .find(|(label, _)| label == key)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(
        value("nether query"),
        Some("Clock minecraft:overworld is at 6000 tick(s)")
    );
    assert_eq!(
        value("overworld query"),
        Some("Clock minecraft:overworld is at 1000 tick(s)")
    );
    assert_eq!(
        value("end query"),
        Some("Clock minecraft:the_end is at 50 tick(s)")
    );
    assert_eq!(
        value("overworld end query"),
        Some("Clock minecraft:the_end is at 7 tick(s)")
    );
}

/// Paper ticks every level's own game time and saves it in that level's
/// `paper/level_overrides`: a world whose nether counter was stored 444000 ticks ahead of
/// the overworld's reads back with that distance in both dimensions, after a stay in the
/// nether too. Each server creates the world, the counters are edited in the saved files,
/// and the server restarts on them frozen; the distance is what is compared, so the ticks
/// between the restart and the freeze do not matter.
#[test]
fn dimension_game_time_after_a_nether_stay() {
    use plank_anvil::nbt_file::{encode_gzip_nbt, read_gzip_nbt};
    use plank_testkit::tick_cases::{TickScript, TickServer, TickSetup};

    let run = |kind: Kind| {
        let tick_kind = match kind {
            Kind::Paper => plank_testkit::tick_cases::Kind::Paper,
            Kind::Plank => plank_testkit::tick_cases::Kind::Plank,
        };
        let setup = TickSetup::default().with_dimensions(FLAT_ALL);
        // Phase 1: create the world and let the server save it.
        let server = TickServer::start(tick_kind, &setup).unwrap();
        runtime().block_on(async {
            let mut script = TickScript::start(&server, &["Alpha"]).await.unwrap();
            script.steps("settle", 2).await.unwrap();
            script.finish().await.unwrap();
        });
        let world = server.stop().unwrap();
        // Store a nether counter 444000 ahead of the overworld's, in the saved files.
        for (level, value) in [("overworld", 111_000i64), ("the_nether", 555_000i64)] {
            let path = world
                .path()
                .join("dimensions/minecraft")
                .join(level)
                .join("data/paper/level_overrides.dat");
            let mut root = read_gzip_nbt(&path)
                .unwrap()
                .expect("level_overrides exists");
            root.compound_entry("data").insert("game_time", value);
            std::fs::write(&path, encode_gzip_nbt(&root).unwrap()).unwrap();
        }
        // Phase 2: restart on the edited world, frozen, and query both dimensions.
        let setup = setup.clone().with_world(world.path());
        let server = TickServer::start(tick_kind, &setup).unwrap();
        let rows = runtime().block_on(async {
            let mut script = TickScript::start(&server, &["Alpha"]).await.unwrap();
            let gametime = |answer: &str| -> i64 {
                answer
                    .split_whitespace()
                    .find_map(|word| word.parse::<i64>().ok())
                    .unwrap_or_else(|| panic!("no number in gametime answer {answer:?}"))
            };
            let overworld = gametime(
                &script
                    .command("execute in minecraft:overworld run time query gametime")
                    .await
                    .unwrap(),
            );
            let nether = gametime(
                &script
                    .command("execute in minecraft:the_nether run time query gametime")
                    .await
                    .unwrap(),
            );
            script.finish().await.unwrap();
            vec![
                (
                    "nether minus overworld gametime".to_owned(),
                    (nether - overworld).to_string(),
                ),
                (
                    "nether gametime at its saved value or past".to_owned(),
                    (nether >= 555_000).to_string(),
                ),
                (
                    "overworld gametime at its saved value or past".to_owned(),
                    (overworld >= 111_000).to_string(),
                ),
            ]
        });
        let _ = server.stop().unwrap();
        rows
    };
    let (paper, plank) = on_both(run);
    assert_same(&paper, &plank);
    let row = paper
        .iter()
        .find(|(label, _)| label == "nether minus overworld gametime")
        .map(|(_, value)| value.as_str());
    assert_eq!(row, Some("444000"));
}

// ---------------------------------------------------------------------------------------------
// 5. Death and the bed
// ---------------------------------------------------------------------------------------------

/// A player dies in the nether, sees the death screen and respawns.
#[test]
fn death_and_respawn_from_the_nether() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            // The death screen stays until its button is pressed.
            alpha.stay_dead();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            let mut players = [("Alpha", alpha)];
            step_travel(
                &mut rcon,
                "1 into the nether",
                "execute in minecraft:the_nether run tp Alpha 5.5 100.0 5.5",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            // A player is invulnerable until its client has loaded the new level (the
            // `player_loaded` packet or a 60 tick timeout): past that window on both sides.
            players[0].1.pump_for(Duration::from_secs(4)).await.unwrap();
            // /kill also kills a creative player, which is never kicked for flying.
            step(&mut rcon, "2 kill", "kill Alpha", &mut players, &mut out).await;
            // The death screen's button.
            let mark = players[0].1.mark();
            respawn_button(&mut players, "3 respawn").await;
            out.push((
                "3 respawn".to_owned(),
                rows(players[0].1.trace(), mark).join("\n"),
            ));
            // Dying in the end respawns in the overworld too.
            step_travel(
                &mut rcon,
                "4 into the end",
                "execute in minecraft:the_end run tp Alpha 100.5 80.0 0.5",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            // Past the invulnerability of a client that has not loaded the level.
            players[0].1.pump_for(Duration::from_secs(4)).await.unwrap();
            step(
                &mut rcon,
                "5 kill in the end",
                "kill Alpha",
                &mut players,
                &mut out,
            )
            .await;
            let mark = players[0].1.mark();
            respawn_button(&mut players, "6 respawn").await;
            out.push((
                "6 respawn".to_owned(),
                rows(players[0].1.trace(), mark).join("\n"),
            ));
            let [(_, alpha)] = players;
            alpha.disconnect().await.unwrap();
        });
        out
    };
    let (paper, plank) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    assert_same(&paper, &plank);
}

/// Using a bed in the nether and in the end blows it up (power 5, with fire): the bed is gone,
/// the explosion is where and as big as Paper's. The blocks it destroys are random and not
/// compared.
#[test]
fn bed_explodes_in_the_nether_and_the_end() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            let mut players = [("Alpha", alpha)];
            for (label, dimension, x) in [("nether", NETHER, 8), ("end", END, 108)] {
                step(
                    &mut rcon,
                    &format!("{label} 1 go"),
                    &format!("execute in {dimension} run tp Alpha {x}.5 100.0 6.5"),
                    &mut players,
                    &mut out,
                )
                .await;
                let replies: Vec<String> = [("foot", 8), ("head", 9)]
                    .into_iter()
                    .map(|(part, z)| {
                        rcon.command(&format!(
                            "execute in {dimension} run setblock {x} 100 {z} \
                             minecraft:red_bed[facing=south,part={part}]"
                        ))
                        .unwrap()
                        .trim()
                        .to_owned()
                    })
                    .collect();
                out.push((format!("{label} 1b bed reply"), replies.join("\n")));
                settle(&mut players[0].1).await;
                let mark = players[0].1.mark();
                players[0]
                    .1
                    .use_item_on(
                        InteractionHand::MainHand,
                        BlockPos::new(x, 100, 9),
                        direction::UP,
                        face_centre(direction::UP),
                    )
                    .await
                    .unwrap();
                settle(&mut players[0].1).await;
                let shown: Vec<String> = rows_with(players[0].1.trace(), mark, &["block_update"])
                    .into_iter()
                    .filter(|r| {
                        r.starts_with("explode")
                            || r.starts_with(&format!("block_update {x} 100 8 "))
                            || r.starts_with(&format!("block_update {x} 100 9 "))
                    })
                    .collect();
                out.push((format!("{label} 2 use the bed"), shown.join("\n")));
            }
            let [(_, alpha)] = players;
            alpha.disconnect().await.unwrap();
        });
        out
    };
    let (paper, plank) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    assert_same(&paper, &plank);
}

// ---------------------------------------------------------------------------------------------
// 6. Level types
// ---------------------------------------------------------------------------------------------

/// What a level type shows a joining player: the login flags, the world spawn, the first
/// position and, for the debug world, every chunk in view exactly.
#[test]
fn level_types_differential() {
    let mut failures = Vec::new();
    for level_type in [
        "minecraft:normal",
        "minecraft:amplified",
        "minecraft:large_biomes",
        "minecraft:single_biome_surface",
        FLAT_ALL,
        "minecraft:debug_all_block_states",
    ] {
        println!("== {level_type}");
        let (paper, plank) = on_both(|kind| {
            let server = Server::start(kind, level_type, None);
            server.quiet_rules();
            runtime().block_on(async {
                let mut session = Session::join(server.addr(), "DimLevel").await.unwrap();
                session.wait_ready().await.unwrap();
                settle(&mut session).await;
                session.disconnect().await.unwrap()
            })
        });
        let mut problems = compare::login_diff(
            &compare::first_login(&paper).unwrap(),
            &compare::first_login(&plank).unwrap(),
        );
        let (paper_rows, plank_rows) = (first_rows(&paper), first_rows(&plank));
        // KNOWN (module documentation): the normal level's spawn varies in Paper; it is 71
        // in Plank and the jar.
        let known_normal = |rows: &[String], y: i32| {
            rows == [
                format!("position 0.5 {y} 0.5 yaw 0 pitch 0 relative 0"),
                format!(
                    "default_spawn minecraft:overworld BlockPos {{ x: 0, y: {y}, z: 0 }} yaw 0 pitch 0"
                ),
            ]
        };
        let paper_y = (60..=90).find(|y| known_normal(&paper_rows, *y));
        if level_type == "minecraft:normal" && paper_y.is_some() && known_normal(&plank_rows, 71) {
            println!(
                "KNOWN: the normal level's spawn is y {} in Paper and y 71 in Plank",
                paper_y.unwrap_or_default()
            );
        } else if paper_rows != plank_rows {
            problems.push(format!(
                "world spawn and position: paper {paper_rows:?}, plank {plank_rows:?}"
            ));
        }
        if level_type.ends_with("debug_all_block_states") {
            let paper_views = compare::chunk_views(&paper, OVERWORLD_SECTIONS).unwrap();
            let plank_views = compare::chunk_views(&plank, OVERWORLD_SECTIONS).unwrap();
            if paper_views.keys().ne(plank_views.keys()) {
                problems.push("debug world: the chunks sent differ".to_owned());
            }
            for (pos, view) in &paper_views {
                if let Some(other) = plank_views.get(pos) {
                    problems.extend(
                        compare::diff_chunk(view, other)
                            .into_iter()
                            .filter(|line| !line.contains("light"))
                            .take(5),
                    );
                }
            }
        }
        if !problems.is_empty() {
            failures.push(format!("{level_type}:\n  {}", problems.join("\n  ")));
        }
    }
    assert!(
        failures.is_empty(),
        "level types differ:\n{}",
        failures.join("\n")
    );
}

/// `generator-settings` in `server.properties`: a custom flat world (bedrock under ten
/// stone under grass, one desert biome, no features, lakes or structures) shows the same
/// spawn and the same spawn chunk on both servers.
#[test]
fn flat_generator_settings_differential() {
    const SETTINGS: &str = r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":10},{"block":"minecraft:grass_block","height":1}],"biome":"minecraft:desert","features":false,"lakes":false,"structure_overrides":[]}"#;
    let (paper, plank) = on_both(|kind| {
        let server = Server::start_flat(kind, SETTINGS);
        server.quiet_rules();
        runtime().block_on(async {
            let mut session = Session::join(server.addr(), "DimLevel").await.unwrap();
            session.wait_ready().await.unwrap();
            settle(&mut session).await;
            session.disconnect().await.unwrap()
        })
    });
    let mut problems = compare::login_diff(
        &compare::first_login(&paper).unwrap(),
        &compare::first_login(&plank).unwrap(),
    );
    let (paper_rows, plank_rows) = (first_rows(&paper), first_rows(&plank));
    if paper_rows != plank_rows {
        problems.push(format!(
            "world spawn and position: paper {paper_rows:?}, plank {plank_rows:?}"
        ));
    }
    let paper_views = compare::chunk_views(&paper, OVERWORLD_SECTIONS).unwrap();
    let plank_views = compare::chunk_views(&plank, OVERWORLD_SECTIONS).unwrap();
    match (paper_views.get(&(0, 0)), plank_views.get(&(0, 0))) {
        (Some(paper_chunk), Some(plank_chunk)) => {
            problems.extend(
                compare::diff_chunk(paper_chunk, plank_chunk)
                    .into_iter()
                    .filter(|line| !line.contains("light"))
                    .take(5),
            );
        }
        _ => problems.push("the spawn chunk [0, 0] was not sent on both servers".to_owned()),
    }
    assert!(
        problems.is_empty(),
        "custom flat worlds differ:\n{}",
        problems.join("\n")
    );
}

/// What differs between the two flat spawn chunks of a partial-settings case. A palette
/// keeps the entries no block uses (the air of a layer-filled section) until the chunk is
/// saved and read back. Paper's startup spawn search generates the chunks within two of
/// [0, 0], so the player may get [0, 0] kept in memory or read back from disk: its block
/// containers are not compared between the servers, its biome containers are, as packing
/// cannot change them here (a section's biomes are filled anew from the one plains entry
/// every case names). [3, 3] is first generated by the join on both sides and is compared
/// whole, palettes and bytes included, and Plank's [0, 0] must have the same section bytes
/// as its [3, 3] (every chunk of a flat world is alike). A restart cannot give [0, 0] one
/// state: the official server does not load a stored height sum past 4064.
pub(crate) fn partial_flat_chunk_differences(
    spawn: (&compare::ChunkView, &compare::ChunkView),
    generated: (&compare::ChunkView, &compare::ChunkView),
) -> Vec<String> {
    let mut problems: Vec<String> = compare::diff_chunk(generated.0, generated.1)
        .into_iter()
        .filter(|line| !line.contains("light"))
        .take(5)
        .collect();
    let (paper, plank) = spawn;
    if paper.heightmaps != plank.heightmaps {
        problems.push("chunk [0, 0]: heightmaps differ".to_owned());
    }
    if paper.block_entities != plank.block_entities {
        problems.push("chunk [0, 0]: block entities differ".to_owned());
    }
    for (side, view) in [("paper", paper), ("plank", plank)] {
        if !view.duplicate_heightmaps.is_empty() {
            problems.push(format!("chunk [0, 0]: {side} sent a heightmap twice"));
        }
        if !view.duplicate_block_entities.is_empty() {
            problems.push(format!("chunk [0, 0]: {side} sent a block entity twice"));
        }
    }
    if plank.section_bytes != generated.1.section_bytes {
        problems.push("plank: the section bytes of [0, 0] and [3, 3] differ".to_owned());
    }
    let contents = |view: &compare::ChunkView| -> Vec<_> {
        view.sections
            .iter()
            .map(|s| {
                (
                    (s.non_air, s.fluids, s.blocks.clone()),
                    (s.biomes.clone(), s.biome_bits, s.biome_palette),
                )
            })
            .collect()
    };
    if contents(paper) != contents(plank) {
        problems.push("chunk [0, 0]: blocks, biomes or counts differ".to_owned());
    }
    problems
}

/// `generator-settings` the flat codec only partly reads: the official reader logs the
/// error and uses the partial settings (measured on Paper 26.3 and 26.4). For each case
/// both servers must store the same generator, spawn the same way and send the same chunks
/// (which is compared how: [`partial_flat_chunk_differences`]): a bad layer drops out of
/// the list, a height sum past the dimension height is stored as written, a non-boolean
/// `lakes`/`features` reads as false, and an empty list is a void world.
#[test]
fn flat_generator_settings_partial_differential() {
    const CASES: [(&str, &str); 6] = [
        (
            "unknown block",
            r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:no_such_block","height":5},{"block":"minecraft:stone","height":3}],"biome":"minecraft:plains","features":false,"lakes":false,"structure_overrides":[]}"#,
        ),
        (
            "height 5000",
            r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":5000}],"biome":"minecraft:plains","features":false,"lakes":false,"structure_overrides":[]}"#,
        ),
        (
            "sum past 4064",
            r#"{"layers":[{"block":"minecraft:stone","height":4000},{"block":"minecraft:dirt","height":65}],"biome":"minecraft:plains","features":false,"lakes":false,"structure_overrides":[]}"#,
        ),
        (
            "lakes string",
            r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":3}],"biome":"minecraft:plains","features":false,"lakes":"true","structure_overrides":[]}"#,
        ),
        (
            "features number",
            r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":3}],"biome":"minecraft:plains","features":1,"lakes":false,"structure_overrides":[]}"#,
        ),
        (
            "empty layers",
            r#"{"layers":[],"biome":"minecraft:plains","features":false,"lakes":false,"structure_overrides":[]}"#,
        ),
    ];
    let mut failures = Vec::new();
    for (name, json) in CASES {
        println!("== {name}");
        let (paper, plank) = on_both(|kind| {
            let server = Server::start_flat(kind, json);
            server.quiet_rules();
            let trace = runtime().block_on(async {
                let mut session = Session::join(server.addr(), "DimLevel").await.unwrap();
                session.wait_ready().await.unwrap();
                // The compared chunks, however long the stream pauses before them.
                let arrived = session
                    .pump_until(ARRIVAL, &mut |trace| {
                        let chunks = plank_testkit::client::chunk_positions(trace);
                        chunks.contains(&(0, 0)) && chunks.contains(&(3, 3))
                    })
                    .await
                    .unwrap();
                assert!(arrived, "chunks [0, 0] and [3, 3] arrived");
                session.disconnect().await.unwrap()
            });
            let stored = match server {
                Server::Paper(paper) => {
                    let scratch = tempfile::tempdir().unwrap();
                    let dest = scratch.path().join("captured");
                    paper.stop_and_copy_world(&dest).unwrap();
                    stored_generator(&dest)
                }
                Server::Plank(plank) => {
                    let world = plank.shutdown();
                    stored_generator(world.path())
                }
            };
            (trace, stored)
        });
        let (paper_trace, paper_stored) = paper;
        let (plank_trace, plank_stored) = plank;
        let mut problems = compare::login_diff(
            &compare::first_login(&paper_trace).unwrap(),
            &compare::first_login(&plank_trace).unwrap(),
        );
        let (paper_rows, plank_rows) = (first_rows(&paper_trace), first_rows(&plank_trace));
        if paper_rows != plank_rows {
            problems.push(format!(
                "world spawn and position: paper {paper_rows:?}, plank {plank_rows:?}"
            ));
        }
        if paper_stored != plank_stored {
            problems.push(format!(
                "stored generator: paper {paper_stored}, plank {plank_stored}"
            ));
        }
        let paper_views = compare::chunk_views(&paper_trace, OVERWORLD_SECTIONS).unwrap();
        let plank_views = compare::chunk_views(&plank_trace, OVERWORLD_SECTIONS).unwrap();
        let both = |at| Some((paper_views.get(&at)?, plank_views.get(&at)?));
        match (both((0, 0)), both((3, 3))) {
            (Some(spawn), Some(generated)) => {
                problems.extend(partial_flat_chunk_differences(spawn, generated));
            }
            _ => problems.push("chunk [0, 0] or [3, 3] was not sent on both servers".to_owned()),
        }
        if !problems.is_empty() {
            failures.push(format!("{name}:\n  {}", problems.join("\n  ")));
        }
    }
    assert!(
        failures.is_empty(),
        "partial flat settings differ:\n{}",
        failures.join("\n")
    );
}

/// The overworld generator stored in a copied Paper world (`world_gen_settings`).
fn stored_generator(world: &Path) -> String {
    for file in [
        world.join("dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat"),
        world.join("data/minecraft/world_gen_settings.dat"),
    ] {
        if file.exists() {
            let root = read_gzip_nbt(&file).unwrap().expect("saved data");
            let data = root.compound("data").expect("data compound");
            let (_, stems) = plank_anvil::level::parse_world_gen_settings(data).unwrap();
            return format!("{:?}", stems[0].1);
        }
    }
    "missing world_gen_settings".to_owned()
}

// ---------------------------------------------------------------------------------------------
// 2 and 3. Portals
// ---------------------------------------------------------------------------------------------

/// The falling lava (`minecraft:lava[level=8]`, state 113) below the lava well of the flat
/// nether fortress's castle entrance, at (53, 58, 18) in chunk [3, 1] (see the module
/// documentation).
const WELL_LAVA_UPDATE: &str = "block_update 53 58 18 113";

/// Whether `session` was told of the well's falling lava by a block change at or after `mark`.
fn well_lava_fell(session: &Session, mark: usize) -> bool {
    session.trace().packets[mark..]
        .iter()
        .any(|p| match short_name(p) {
            "block_update" => row(p) == WELL_LAVA_UPDATE,
            "section_blocks_update" => decode::<SectionBlocksUpdate>(p).is_ok_and(|update| {
                (update.section.x, update.section.y, update.section.z) == (3, 3, 1)
                    && update
                        .changes
                        .iter()
                        .any(|c| (c.x, c.y, c.z, c.state) == (5, 10, 2, 113))
            }),
            _ => false,
        })
}

/// Sections of a nether or end chunk packet (height 256).
const TALL_SECTIONS: usize = 16;

/// The chunk packets received from the first `respawn` at or after `mark` (the arrival in
/// another level), by position. Chunks of the old level that were still streaming before the
/// arrival are not part of the dump.
fn views_since(
    session: &Session,
    mark: usize,
    sections: usize,
) -> BTreeMap<(i32, i32), compare::ChunkView> {
    let packets = &session.trace().packets;
    let from = packets[mark..]
        .iter()
        .position(|p| short_name(p) == "respawn")
        .map_or(mark, |at| mark + at);
    let trace = JoinTrace {
        packets: packets[from..].to_vec(),
        ..JoinTrace::default()
    };
    compare::chunk_views(&trace, sections).unwrap()
}

/// Fails when the chunks Paper and Plank sent differ in blocks, biomes, heightmaps or block
/// entities (light is left out: it is compared by the world lab).
fn view_differences(
    label: &str,
    paper: &BTreeMap<(i32, i32), compare::ChunkView>,
    plank: &BTreeMap<(i32, i32), compare::ChunkView>,
) -> String {
    let mut problems = Vec::new();
    if paper.keys().ne(plank.keys()) {
        problems.push(format!(
            "chunks sent: paper {:?}, plank {:?}",
            paper.keys().collect::<Vec<_>>(),
            plank.keys().collect::<Vec<_>>()
        ));
    }
    for (pos, view) in paper {
        if let Some(other) = plank.get(pos) {
            let lines: Vec<String> = compare::diff_chunk(view, other)
                .into_iter()
                .filter(|line| !line.contains("light"))
                .collect();
            problems.extend(lines);
        }
    }
    println!("{label}: {} chunks compared", paper.len());
    if problems.is_empty() {
        String::new()
    } else {
        format!(
            "\n[{label}]\n{}",
            problems[..problems.len().min(20)].join("\n")
        )
    }
}

/// An obsidian frame of 4 by 5 blocks at x 0 to 3, y 100 to 104, z 0 with a nether portal
/// inside, high above the flat ground.
const NETHER_PORTAL: [&str; 2] = [
    "fill 0 100 0 3 104 0 minecraft:obsidian",
    "fill 1 101 0 2 103 0 minecraft:nether_portal[axis=x]",
];

/// What a portal test records: the rows and the chunks seen after each arrival.
type Recorded = (
    Vec<(String, String)>,
    Vec<BTreeMap<(i32, i32), compare::ChunkView>>,
);

/// Item 2: a nether portal round trip on `flat_all_dimensions`: the `respawn` fields and the
/// arrival, a dump of the chunks around the created portal, the walk out of the portal, and
/// the return through the same portal.
#[test]
fn nether_portal_round_trip() {
    let run = |kind: Kind| -> Recorded {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        let mut dumps = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            let mut players = [("Alpha", alpha)];
            step_many(&mut rcon, "1 build", &NETHER_PORTAL, &mut players, &mut out).await;
            // No scheduled tick runs while the arrival's chunks are sent (players still tick
            // and travel), so they hold the generated state on both sides.
            rcon.command("tick freeze").unwrap();
            let mark = players[0].1.mark();
            step_travel(
                &mut rcon,
                "2 enter the portal",
                "tp Alpha 1.5 101.0 0.5",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            dumps.push(views_since(&players[0].1, mark, TALL_SECTIONS));
            rcon.command("tick unfreeze").unwrap();
            let fell = pump_all_until(&mut players, ARRIVAL, &|players| {
                well_lava_fell(&players[0].1, mark)
            })
            .await;
            assert!(fell, "{kind:?}: the fortress well's lava never fell");
            step(
                &mut rcon,
                "3 walk out of the portal",
                "execute as Alpha at @s run tp @s ~6 ~ ~",
                &mut players,
                &mut out,
            )
            .await;
            // The portal cooldown (300 ticks) only runs down outside a portal.
            players[0]
                .1
                .pump_for(Duration::from_secs(17))
                .await
                .unwrap();
            let mark = players[0].1.mark();
            step_travel(
                &mut rcon,
                "4 back into the portal",
                "execute as Alpha at @s run tp @s ~-6 ~ ~",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            dumps.push(views_since(&players[0].1, mark, 24));
            let [(_, alpha)] = players;
            alpha.disconnect().await.unwrap();
        });
        (out, dumps)
    };
    let ((paper, paper_dumps), (mut plank, plank_dumps)) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    // KNOWN (module documentation): the rubber band before the return trip's respawn.
    let rubber_band = "
position 1.5 4 0.5 yaw 0 pitch 0 relative 0
respawn ";
    for (key, value) in &mut plank {
        if key == "4 back into the portal Alpha" && value.contains(rubber_band) {
            println!("KNOWN: Plank resets the stale move before the return trip's respawn");
            *value = value.replacen(
                rubber_band,
                "
respawn ",
                1,
            );
        }
    }
    let mut problems = differences(&paper, &plank);
    for (i, (a, b)) in paper_dumps.iter().zip(&plank_dumps).enumerate() {
        problems.push_str(&view_differences(&format!("arrival {i} chunks"), a, b));
    }
    assert!(problems.is_empty(), "Paper and Plank differ:{problems}");
}

/// Item 2, the item: a stone thrown into the overworld portal comes out of the nether portal
/// next to the player who is already there.
#[test]
fn nether_portal_item_crosses() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            // Beta stays by the overworld portal, so its chunks stay loaded for the item; its
            // rows are compared too.
            let mut beta = Session::join(server.addr(), "Beta").await.unwrap();
            beta.wait_ready().await.unwrap();
            rcon.command("gamemode creative Beta").unwrap();
            settle(&mut beta).await;
            let mut players = [("Alpha", alpha), ("Beta", beta)];
            step_many(&mut rcon, "1 build", &NETHER_PORTAL, &mut players, &mut out).await;
            step_travel(
                &mut rcon,
                "2 enter the portal",
                "tp Alpha 1.5 101.0 0.5",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            step(
                &mut rcon,
                "3 walk out of the portal",
                "execute as Alpha at @s run tp @s ~6 ~ ~",
                &mut players,
                &mut out,
            )
            .await;
            step_item(
                &mut rcon,
                "4 an item in the overworld portal",
                "execute in minecraft:overworld run summon minecraft:item 1.5 101.0 0.5 \
                 {Item:{id:\"minecraft:stone\",count:1}}",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            let [(_, alpha), (_, beta)] = players;
            alpha.disconnect().await.unwrap();
            beta.disconnect().await.unwrap();
        });
        out
    };
    let (paper, mut plank) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    // KNOWN (module documentation): the item's exit position.
    let item_row = "4 an item in the overworld portal Alpha";
    let pinned = |rows: &[(String, String)], expected: &str| {
        rows.iter()
            .any(|(key, value)| key == item_row && value == expected)
    };
    if pinned(&paper, "add_entity type 74 at 1.5 4 0.5")
        && pinned(&plank, "add_entity type 74 at 0.5 4 2.5")
    {
        println!("KNOWN: the item leaves the nether portal elsewhere");
        for (key, value) in &mut plank {
            if key == item_row {
                "add_entity type 74 at 1.5 4 0.5".clone_into(value);
            }
        }
    }
    assert_same(&paper, &plank);
}

/// Item 3: the end portal. The player arrives at (100.5, 49, 0.5) on the obsidian platform;
/// leaving the end through a portal inside it the first time shows the credits (`game_event`
/// 4) and waits for the client's respawn request, which returns it to the overworld spawn.
#[test]
fn end_portal_arrival_and_credits() {
    let run = |kind: Kind| -> Recorded {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        let mut dumps = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            let mut players = [("Alpha", alpha)];
            step(
                &mut rcon,
                "1 build",
                "fill 0 100 0 2 100 2 minecraft:end_portal",
                &mut players,
                &mut out,
            )
            .await;
            let mark = players[0].1.mark();
            step_travel(
                &mut rcon,
                "2 enter the portal",
                "tp Alpha 1.5 100.1 1.5",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            dumps.push(views_since(&players[0].1, mark, TALL_SECTIONS));
            step(
                &mut rcon,
                "3 an end portal in the end",
                "execute in minecraft:the_end run fill 100 49 6 102 49 8 minecraft:end_portal",
                &mut players,
                &mut out,
            )
            .await;
            let mark = players[0].1.mark();
            let exit = "execute in minecraft:the_end run tp Alpha 101.5 49.1 7.5";
            leave_to_credits(&mut rcon, exit, &mut players).await;
            // The credits screen's end: the client asks to respawn.
            respawn_button(&mut players, "4 leave the end").await;
            out.push((
                "4 leave the end".to_owned(),
                rows(players[0].1.trace(), mark).join("\n"),
            ));
            let [(_, alpha)] = players;
            alpha.disconnect().await.unwrap();
        });
        (out, dumps)
    };
    let ((paper, paper_dumps), (plank, plank_dumps)) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    let mut problems = differences(&paper, &plank);
    let leave = paper
        .iter()
        .find(|(k, _)| k == "4 leave the end")
        .map_or_default(|(_, v)| v.clone());
    if !leave.lines().any(|r| r.starts_with("game_event 4 ")) {
        problems.push_str(
            "
Paper no longer shows the credits",
        );
    }
    problems.push_str(&view_differences(
        "end arrival chunks",
        &paper_dumps[0],
        &plank_dumps[0],
    ));
    assert!(problems.is_empty(), "Paper and Plank differ:{problems}");
}

/// A later exit through the end portal travels at once on Paper, which reads the bed far away
/// on the spot; Plank waits for its chunks. Both end beside the bed with the same packets.
#[test]
fn a_later_end_exit_reaches_a_far_bed() {
    let run = |kind: Kind| {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            let mut players = [("Alpha", alpha)];
            step(
                &mut rcon,
                "1 the portal at the spawn",
                "fill 0 100 0 2 100 2 minecraft:end_portal",
                &mut players,
                &mut out,
            )
            .await;
            step(
                &mut rcon,
                "2 go far",
                "tp Alpha 4000.5 100.0 4002.5",
                &mut players,
                &mut out,
            )
            .await;
            // No level change, so quiet alone would not show that the far chunks are there.
            let loaded = pump_all_until(&mut players, ARRIVAL, &|players| {
                let received = players[0].1.chunk_positions();
                view_chunks((250, 250))
                    .iter()
                    .all(|chunk| received.contains(chunk))
            })
            .await;
            assert!(loaded, "2 go far: the chunks around the arrival never came");
            step_many(
                &mut rcon,
                "3 build the bed",
                &[
                    "fill 3996 99 3996 4004 99 4006 minecraft:stone",
                    "setblock 4000 100 4000 minecraft:red_bed[facing=south,part=foot]",
                    "setblock 4000 100 4001 minecraft:red_bed[facing=south,part=head]",
                ],
                &mut players,
                &mut out,
            )
            .await;
            let mark = players[0].1.mark();
            players[0]
                .1
                .use_item_on(
                    InteractionHand::MainHand,
                    BlockPos::new(4000, 100, 4001),
                    direction::UP,
                    face_centre(direction::UP),
                )
                .await
                .unwrap();
            settle(&mut players[0].1).await;
            out.push((
                "4 use the bed".to_owned(),
                rows_with(players[0].1.trace(), mark, &["system_chat"]).join("\n"),
            ));
            step_travel(
                &mut rcon,
                "5 into the end",
                "tp Alpha 1.5 100.1 1.5",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            step(
                &mut rcon,
                "6 an end portal in the end",
                "execute in minecraft:the_end run fill 100 49 6 102 49 8 minecraft:end_portal",
                &mut players,
                &mut out,
            )
            .await;
            // The first exit: the credits, then the respawn request.
            let exit = "execute in minecraft:the_end run tp Alpha 101.5 49.1 7.5";
            leave_to_credits(&mut rcon, exit, &mut players).await;
            respawn_button(&mut players, "the first exit").await;
            step_travel(
                &mut rcon,
                "7 into the end again",
                "execute in minecraft:overworld run tp Alpha 1.5 100.1 1.5",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            // Past the unload delay of the bed's and the spawn's chunks.
            players[0]
                .1
                .pump_for(Duration::from_secs(30))
                .await
                .unwrap();
            step_travel(
                &mut rcon,
                "8 leave the end again",
                "execute in minecraft:the_end run tp Alpha 101.5 49.1 7.5",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            let [(_, alpha)] = players;
            alpha.disconnect().await.unwrap();
        });
        out
    };
    let (paper, plank) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    let leave = paper
        .iter()
        .find(|(k, _)| k == "8 leave the end again Alpha")
        .map_or_default(|(_, v)| v.clone());
    assert!(
        leave.contains("position 40") || leave.contains("position 39"),
        "Paper returns beside the bed: {leave}"
    );
    assert_same(&paper, &plank);
}

/// The `Pos` a `data get` answered with, as three floats.
fn pos_answer(answer: &str) -> Option<(f64, f64, f64)> {
    let list = answer.split('[').nth(1)?.split(']').next()?;
    let mut values = list
        .split(',')
        .filter_map(|v| v.trim().trim_end_matches(['d', 'f']).parse::<f64>().ok());
    Some((values.next()?, values.next()?, values.next()?))
}

/// Tracking review 4, the cart: a minecart carrying a pig through a nether portal arrives
/// in the nether with the pig still aboard (both servers must carry them together).
#[test]
fn nether_portal_minecart_carries_its_pig() {
    fn pos_in(rcon: &mut Rcon, level: &str, kind: &str) -> Option<(f64, f64, f64)> {
        let answer = rcon
            .command(&format!(
                "execute in {level} run data get entity @e[type=minecraft:{kind},limit=1] Pos"
            ))
            .unwrap();
        pos_answer(&answer)
    }
    let run = |kind: Kind| -> [bool; 4] {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        runtime().block_on(async {
            let mut rcon = server.connect();
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            for command in NETHER_PORTAL {
                rcon.command(command).unwrap();
            }
            let answer = rcon
                .command(
                    "execute in minecraft:overworld run summon minecraft:minecart 1.5 101.0 0.5 \
                     {Passengers:[{id:\"minecraft:pig\",PersistenceRequired:1b,Silent:1b}]}",
                )
                .unwrap();
            assert!(
                answer.contains("Summoned"),
                "the cart was summoned: {answer}"
            );
            // The cart stands inside the portal; give its journey time to build the far
            // side. It was summoned at y=101; the far portal stands near the nether
            // floor, so only a low answered position means it has crossed.
            let crossed = |pos: Option<(f64, f64, f64)>| pos.is_some_and(|p| p.1 < 50.0);
            let mut arrived = (None, None);
            for _ in 0..30 {
                alpha.pump_for(Duration::from_secs(1)).await.unwrap();
                let cart = pos_in(&mut rcon, NETHER, "minecart");
                let pig = pos_in(&mut rcon, NETHER, "pig");
                arrived = (cart, pig);
                if crossed(arrived.0) && crossed(arrived.1) {
                    break;
                }
            }
            let (cart, pig) = arrived;
            let together = match (cart, pig) {
                (Some(c), Some(p)) => {
                    (c.0 - p.0).abs() < 3.0 && (c.1 - p.1).abs() < 3.0 && (c.2 - p.2).abs() < 3.0
                }
                _ => false,
            };
            // (A same-name selector from the console answers across levels on Paper, so
            // "no cart in the overworld" cannot be asked this way; the arrived low
            // position is the evidence of the crossing.)
            let facts = [crossed(cart), crossed(pig), together, crossed(cart)];
            alpha.disconnect().await.unwrap();
            facts
        })
    };
    let (paper, plank) = on_both(run);
    for (name, facts) in [("Paper", &paper), ("Plank", &plank)] {
        assert!(
            facts.iter().all(|f| *f),
            "{name}: the cart and its pig did not cross together: {facts:?}"
        );
    }
    assert_eq!(paper, plank, "Paper and Plank differ");
}

/// Entities that may not use portals stay where they are (official 26.3 and 26.4
/// `canUsePortal` overrides; Paper keeps the wither at never): a wither summoned inside a
/// lit nether portal, and the ender dragon after it, are found in the overworld afterwards
/// and in no other level — on Paper and on Plank alike. Presence is read back with
/// `/data get entity` per level and compared as here/absent rows. (The heart-bound
/// creaking and the sleeping mob are pinned by unit tests: a creaking bound by summoned
/// NBT is not bound on Paper, so no clean Docker setup exists for it.)
#[test]
fn portal_refusals_keep_the_wither_and_the_dragon_here() {
    let run = |kind: Kind| -> Vec<String> {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out: Vec<String> = Vec::new();
        let mut rows = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            let mut players = [("Alpha", alpha)];
            step_many(
                &mut rcon,
                "1 build",
                &NETHER_PORTAL,
                &mut players,
                &mut rows,
            )
            .await;
            let here = |rcon: &mut Rcon, kind: &str, tag: &str, rows: &mut Vec<String>| {
                // `distance=` makes the selector world-limited (one level), unlike a bare
                // `@e` selector, which searches every level.
                for level in ["minecraft:overworld", END, NETHER] {
                    let reply = rcon
                        .command(&format!(
                            "execute in {level} run data get entity \
                             @e[type=minecraft:{kind},tag={tag},limit=1,distance=..200] Pos"
                        ))
                        .unwrap();
                    let absent = !reply.contains("entity data: [");
                    rows.push(format!(
                        "{kind} {tag} in {level}: {}",
                        if absent { "absent" } else { "here" }
                    ));
                }
            };
            rcon.command("summon minecraft:wither 1.5 101.5 0.5 {Tags:[\"refusal_test\"]}")
                .unwrap();
            settle(&mut players[0].1).await;
            here(&mut rcon, "wither", "refusal_test", &mut out);
            rcon.command("kill @e[type=minecraft:wither,tag=refusal_test]")
                .unwrap();
            settle(&mut players[0].1).await;
            rcon.command("summon minecraft:ender_dragon 1.5 101.5 0.5 {Tags:[\"refusal_test\"]}")
                .unwrap();
            settle(&mut players[0].1).await;
            here(&mut rcon, "ender_dragon", "refusal_test", &mut out);
            let [(_, alpha)] = players;
            alpha.disconnect().await.unwrap();
        });
        out.retain(|row| row.contains(": here") || row.contains(": absent"));
        out
    };
    let (paper, plank) = on_both(run);
    for row in &paper {
        println!("paper {row}");
    }
    let expected: Vec<String> = [
        "wither refusal_test in minecraft:overworld: here",
        "wither refusal_test in minecraft:the_end: absent",
        "wither refusal_test in minecraft:the_nether: absent",
        "ender_dragon refusal_test in minecraft:overworld: here",
        "ender_dragon refusal_test in minecraft:the_end: absent",
        "ender_dragon refusal_test in minecraft:the_nether: absent",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    assert_eq!(paper, expected, "Paper's own answers");
    assert_eq!(plank, expected, "Plank's answers");
}

/// An item leaving the End through its portal arrives at the world spawn column at the
/// first free height (official `adjustSpawnLocation`), the same row on Paper and Plank:
/// the overworld watcher's `add_entity` for the item at the spawn.
#[test]
fn item_leaves_the_end_at_the_spawn_height() {
    let run = |kind: Kind| -> Vec<(String, String)> {
        let server = Server::start(kind, FLAT_ALL, None);
        server.quiet_rules();
        let mut rcon = server.connect();
        let mut out = Vec::new();
        runtime().block_on(async {
            let mut alpha = Session::join(server.addr(), "Alpha").await.unwrap();
            alpha.wait_ready().await.unwrap();
            rcon.command("gamemode creative Alpha").unwrap();
            settle(&mut alpha).await;
            let mut beta = Session::join(server.addr(), "Beta").await.unwrap();
            beta.wait_ready().await.unwrap();
            rcon.command("gamemode creative Beta").unwrap();
            settle(&mut beta).await;
            let mut players = [("Alpha", alpha), ("Beta", beta)];
            // Beta in the End keeps the portal's chunk ticking; Alpha watches the spawn.
            step_travel(
                &mut rcon,
                "1 beta to the end",
                "execute in minecraft:the_end run tp Beta 108.5 53.5 0.5",
                "Beta",
                &mut players,
                &mut out,
            )
            .await;
            step(
                &mut rcon,
                "2 an end portal in the end",
                "execute in minecraft:the_end run fill 100 49 0 100 49 0 minecraft:end_portal",
                &mut players,
                &mut out,
            )
            .await;
            step_item(
                &mut rcon,
                "3 an item in the end portal",
                "execute in minecraft:the_end run summon minecraft:item 100.5 49.5 0.5 \
                 {Item:{id:\"minecraft:stone\",count:1}}",
                "Alpha",
                &mut players,
                &mut out,
            )
            .await;
            let [(_, alpha), (_, beta)] = players;
            alpha.disconnect().await.unwrap();
            beta.disconnect().await.unwrap();
        });
        out
    };
    let (paper, plank) = on_both(run);
    for (key, value) in &paper {
        println!("paper {key}: {value}");
    }
    // Only Alpha's item row at the spawn is compared (the End-side rows carry the
    // crossing's own packets).
    let item_rows = |rows: &[(String, String)]| -> Vec<String> {
        rows.iter()
            .filter(|(key, _)| key == "3 an item in the end portal Alpha")
            .flat_map(|(_, value)| {
                value
                    .lines()
                    .filter(|line| line.starts_with("add_entity"))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let (paper_rows, plank_rows) = (item_rows(&paper), item_rows(&plank));
    assert_eq!(
        paper_rows.len(),
        1,
        "Paper's item at the spawn: {paper_rows:?}"
    );
    assert_eq!(plank_rows, paper_rows, "Plank's item at the spawn");
}
