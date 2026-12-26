//! Advancement trigger call sites against a throwaway Paper 26.3: the same script runs on
//! Paper and on an in-process Plank, and for each scenario the compared row is what the
//! completion produced on the client — the criteria the `update_advancements` packet
//! marked obtained for the scenario's advancement, and the chat announcement line — so both
//! the packet and the chat line are compared, in the style of
//! [`crate::differential_recipes::advancement_completion_order`].
//!
//! * `breed`: two cows fed wheat (`husbandry/breed_an_animal`);
//! * `tame`: a wolf tamed with bones (`husbandry/tame_an_animal`, looped until it takes);
//! * `cure`: a zombie villager fed a golden apple under weakness, its conversion hurried
//!   (`story/cure_zombie_villager`);
//! * `golem`: an iron golem built by hand (`adventure/summon_iron_golem`);
//! * `enchant`: the cheapest offer of an enchanting table taken (`story/enchant_item`);
//! * `brew`: an awkward potion taken from a brewing stand (`nether/brew_potion`);
//! * `arrow`: a loaded crossbow loosed (`adventure/ol_betsy`);
//! * `trident`: a thrown trident hurting a cow (`adventure/throw_trident`);
//! * `totem`: a fatal `/damage` with a totem in the off hand (`adventure/totem_of_undying`).
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_advancements::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// One linear script.
#![allow(clippy::too_many_lines)]

use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, ClickType, ContainerButtonClick, Interact, InteractionHand, PlayerActionKind,
    UpdateAdvancements,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{State, decode_exact};
use plank_testkit::client::{JoinTrace, SystemMessage, decode};
use plank_testkit::inventory_cases::{
    Options, Report, STONE_FLOOR, Script, Server, assert_rows, blind, rows, side_by_side,
};
use plank_types::{BlockPos, Vec3};

/// The quiet period of the script (as in `differential_recipes`).
const QUIET: Duration = Duration::from_millis(300);

/// The ticks a brew is given: its 400, and the tick that starts it.
const BREW_TICKS: i64 = 410;

/// The longest wait for something the server owes the script: reaching it fails the run.
const LIMIT: Duration = Duration::from_secs(60);

/// Reads Alpha until `done` holds for its trace, then settles. `what` names the step.
pub(crate) async fn read_until(
    s: &mut Script<'_>,
    what: &str,
    mut done: impl FnMut(&JoinTrace) -> bool,
) -> Result<()> {
    let arrived = s.session("Alpha")?.pump_until(LIMIT, &mut done).await?;
    anyhow::ensure!(arrived, "{what}: not received within {LIMIT:?}");
    s.settle().await
}

/// Reads Alpha until a container was opened since `from`; returns its id.
async fn opened(s: &mut Script<'_>, what: &str, from: usize) -> Result<i32> {
    read_until(s, what, |t| {
        t.play_since_name(from, "minecraft:open_screen")
            .next()
            .is_some()
    })
    .await?;
    s.open_menu("Alpha")
}

/// Reads Alpha until `count` entities of `type_name` spawned since `from`; returns their ids.
async fn spawned(
    s: &mut Script<'_>,
    from: usize,
    type_name: &str,
    count: usize,
) -> Result<Vec<i32>> {
    read_until(s, type_name, |t| {
        spawned_ids(t, from, type_name).len() >= count
    })
    .await?;
    Ok(spawned_ids(s.session("Alpha")?.trace(), from, type_name))
}

/// What the in-process server has logged in this test process.
static PLANK_LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Writes to the test output and keeps a copy in [`PLANK_LOG`].
struct KeptLog;

impl std::io::Write for KeptLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        PLANK_LOG.lock().unwrap().extend_from_slice(buf);
        print!("{}", String::from_utf8_lossy(buf));
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Prints the in-process server's log with the test output (once per test binary).
fn log_to_stdout() {
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(|| KeptLog)
        .try_init();
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

const OPTIONS: Options = Options { recipes: true };

/// The scenario's completion rows since `from`: every criterion the update packets marked
/// obtained for `target` (`adv <id>#<criterion>`, sorted within a packet) and every
/// advancement announcement chat line for it.
fn scenario_rows(trace: &JoinTrace, from: usize, target: &str) -> Vec<String> {
    let title_key = format!(
        "advancements.{}.title",
        target.trim_start_matches("minecraft:").replace('/', ".")
    );
    // The criteria and the announcements as two sorted groups: Paper sends the chat
    // announcement between a completion's rewards and the next completion, Plank queues
    // it until the trigger is over (known-differences.md), so the interleaving differs
    // by design. The offline UUID in the announcement's hover differs per server.
    let mut adv: Vec<String> = Vec::new();
    let mut chats: Vec<String> = Vec::new();
    for packet in trace.packets.iter().skip(from) {
        if packet.state != State::Play {
            continue;
        }
        if packet.id == cb::UPDATE_ADVANCEMENTS
            && let Ok(update) = decode_exact::<UpdateAdvancements>(&packet.body)
        {
            adv.extend(
                update
                    .progress
                    .iter()
                    .filter(|entry| entry.id.to_string() == target)
                    .flat_map(|entry| {
                        entry
                            .progress
                            .criteria
                            .iter()
                            .filter(|criterion| criterion.progress.0.is_some())
                            .map(|criterion| format!("adv {target}#{}", criterion.name))
                    }),
            );
        } else if packet.id == cb::SYSTEM_CHAT
            && let Ok(message) = plank_testkit::client::SystemMessage::from_body(&packet.body)
        {
            let line = format!("chat {:?}", message.component);
            if line.contains(&title_key) {
                chats.push(mask_uuid(&line));
            }
        }
    }
    adv.sort();
    chats.sort();
    adv.extend(chats);
    adv
}

/// The offline UUID in an announcement's hover, masked (it differs per server).
fn mask_uuid(line: &str) -> String {
    let Some(start) = line.find("IntArray([") else {
        return line.to_owned();
    };
    let Some(end) = line[start..].find("])") else {
        return line.to_owned();
    };
    format!(
        "{}IntArray[<uuid>]{})",
        &line[..start],
        &line[start + end + 2..]
    )
}

/// Waits for the scenario's completion (proof that it fired on this server), then puts its rows.
async fn put_scenario(s: &mut Script<'_>, name: &str, from: usize, target: &str) -> Result<()> {
    read_until(s, &format!("{name}: {target} never completed"), |t| {
        !scenario_rows(t, from, target).is_empty()
    })
    .await?;
    let found = scenario_rows(s.session("Alpha")?.trace(), from, target);
    s.put(name, found.join(" | "));
    Ok(())
}

/// The entity ids of `type_name` spawned since `from`, in spawn order (the packet's
/// entity type id is a protocol registry id, resolved by name).
fn spawned_ids(trace: &JoinTrace, from: usize, type_name: &str) -> Vec<i32> {
    trace
        .packets
        .iter()
        .skip(from)
        .filter(|packet| packet.state == State::Play && packet.id == cb::ADD_ENTITY)
        .filter_map(|packet| decode_exact::<AddEntity>(&packet.body).ok())
        .filter(|entity| {
            u32::try_from(entity.entity_type.0)
                .ok()
                .and_then(|id| plank_items::registry::entry_of("minecraft:entity_type", id))
                == Some(type_name)
        })
        .map(|entity| entity.entity_id.0)
        .collect()
}

/// Alpha interacts (main hand) with the entity `id`.
async fn interact(s: &mut Script<'_>, id: i32) -> Result<()> {
    s.session("Alpha")?
        .send(&Interact {
            entity_id: VarInt(id),
            hand: InteractionHand::MainHand,
            location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    Ok(())
}

/// Charging `what` is held in the main hand: Alpha starts using it, waits `hold` server
/// ticks, releases.
async fn charge_and_release(s: &mut Script<'_>, yaw: f32, pitch: f32, hold: i64) -> Result<()> {
    let session = s.session("Alpha")?;
    session
        .use_item(InteractionHand::MainHand, yaw, pitch)
        .await?;
    s.wait_server_ticks(hold).await?;
    s.session("Alpha")?
        .player_action(
            PlayerActionKind::ReleaseUseItem,
            BlockPos::new(0, 0, 0),
            0,
            0,
        )
        .await?;
    Ok(())
}

async fn triggers(s: &mut Script<'_>) -> Result<()> {
    s.join("Alpha").await?;
    s.quietly("tp Alpha 0.5 -60 0.5 0 0").await?;
    s.quietly("gamemode survival Alpha").await?;
    s.quietly("difficulty normal").await?;
    s.quietly(STONE_FLOOR).await?;
    s.quietly("effect give Alpha minecraft:resistance 9999 4")
        .await?;

    // ---- breed ----------------------------------------------------------------------------
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:wheat 2").await?;
    let from = s.session("Alpha")?.mark();
    s.quietly("summon minecraft:cow 1.5 -60 0.5").await?;
    s.quietly("summon minecraft:cow 2.5 -60 0.5").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    let cows = spawned(s, from, "minecraft:cow", 2).await?;
    // The calf is due 58 to 59 ticks after the goal starts; the loop leaves at the first
    // success.
    for _ in 0..30 {
        interact(s, cows[0]).await?;
        interact(s, cows[1]).await?;
        s.wait(Duration::from_millis(200)).await?;
        if !scenario_rows(
            s.session("Alpha")?.trace(),
            from,
            "minecraft:husbandry/breed_an_animal",
        )
        .is_empty()
        {
            break;
        }
    }
    put_scenario(s, "breed", from, "minecraft:husbandry/breed_an_animal").await?;
    s.quietly("kill @e[type=minecraft:cow]").await?;

    // ---- tame -----------------------------------------------------------------------------
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:bone 32").await?;
    let from = s.session("Alpha")?.mark();
    s.quietly("summon minecraft:wolf 1.5 -60 0.5 {NoAI:1b}")
        .await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    let wolves = spawned(s, from, "minecraft:wolf", 1).await?;
    for _ in 0..24 {
        interact(s, wolves[0]).await?;
        s.wait(Duration::from_millis(150)).await?;
        if !scenario_rows(
            s.session("Alpha")?.trace(),
            from,
            "minecraft:husbandry/tame_an_animal",
        )
        .is_empty()
        {
            break;
        }
    }
    put_scenario(s, "tame", from, "minecraft:husbandry/tame_an_animal").await?;
    s.quietly("kill @e[type=minecraft:wolf]").await?;

    // ---- cure -----------------------------------------------------------------------------
    // Night, so the patient does not burn while the script settles; NoAI, so it stays put.
    s.quietly("gamerule advance_time false").await?;
    s.quietly("time set night").await?;
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:golden_apple 1").await?;
    let from = s.session("Alpha")?.mark();
    s.quietly("summon minecraft:zombie_villager 1.5 -60 0.5 {NoAI:1b}")
        .await?;
    let effect_answer = s
        .quietly("execute at Alpha run effect give @e[type=minecraft:zombie_villager,distance=..6,limit=1] minecraft:weakness 60 0")
        .await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    let patient = spawned(s, from, "minecraft:zombie_villager", 1).await?;
    interact(s, patient[0]).await?;
    // The server must have registered the conversion's starter before the time is hurried:
    // modifying it first would finish the cure with nobody credited.
    s.handled("Alpha").await?;
    let mut modify_answer = String::new();
    for _ in 0..8 {
        modify_answer = s
            .quietly(
                "execute at Alpha run data modify entity @e[type=minecraft:zombie_villager,distance=..6,limit=1] ConversionTime set value 10",
            )
            .await?;
        s.wait(Duration::from_millis(700)).await?;
        if !scenario_rows(
            s.session("Alpha")?.trace(),
            from,
            "minecraft:story/cure_zombie_villager",
        )
        .is_empty()
        {
            break;
        }
    }
    let conversion_time = s
        .quietly("execute at Alpha run data get entity @e[type=minecraft:zombie_villager,distance=..6,limit=1] ConversionTime")
        .await
        .unwrap_or_default();
    put_scenario(s, "cure", from, "minecraft:story/cure_zombie_villager")
        .await
        .with_context(|| {
            format!(
                "effect: {effect_answer}; modify: {modify_answer}; \
                 conversion_time: {conversion_time}"
            )
        })?;
    s.quietly("time set day").await?;
    s.quietly("kill @e[type=minecraft:zombie_villager]").await?;
    s.quietly("kill @e[type=minecraft:villager]").await?;

    // ---- golem ----------------------------------------------------------------------------
    let from = s.session("Alpha")?.mark();
    for command in [
        "setblock 10 -59 2 minecraft:iron_block",
        "setblock 11 -59 2 minecraft:iron_block",
        "setblock 12 -59 2 minecraft:iron_block",
        "setblock 11 -60 2 minecraft:iron_block",
        "tp Alpha 12.5 -60 2.5 0 0",
        "item replace entity Alpha weapon.mainhand with minecraft:carved_pumpkin",
    ] {
        s.quietly(command).await?;
    }
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(11, -59, 2),
            1,
            [0.5, 1.0, 0.5],
        )
        .await?;
    s.wait(Duration::from_millis(600)).await?;
    put_scenario(s, "golem", from, "minecraft:adventure/summon_iron_golem").await?;
    s.quietly("kill @e[type=minecraft:iron_golem]").await?;
    s.quietly("tp Alpha 0.5 -60 0.5 0 0").await?;

    // ---- enchant --------------------------------------------------------------------------
    s.quietly("clear Alpha").await?;
    s.quietly("setblock 3 -60 -3 minecraft:enchanting_table")
        .await?;
    for (dx, dy, dz) in plank_game::menu::enchanting::bookshelf_offsets().take(12) {
        s.quietly(&format!(
            "setblock {} {} {} minecraft:bookshelf",
            3 + dx,
            -60 + dy,
            -3 + dz
        ))
        .await?;
    }
    s.quietly("xp set Alpha 30 levels").await?;
    s.quietly("give Alpha minecraft:diamond_sword").await?;
    s.quietly("give Alpha minecraft:lapis_lazuli 3").await?;
    let from = s.session("Alpha")?.mark();
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(3, -60, -3),
            1,
            [0.5, 1.0, 0.5],
        )
        .await?;
    let w = opened(s, "enchant: the table's menu", from).await?;
    s.session("Alpha")?
        .click(&blind(w, 29, 0, ClickType::QuickMove))
        .await?;
    s.session("Alpha")?
        .click(&blind(w, 30, 0, ClickType::QuickMove))
        .await?;
    s.wait(Duration::from_millis(400)).await?;
    s.session("Alpha")?
        .send(&ContainerButtonClick {
            container_id: VarInt(w),
            button_id: VarInt(0),
        })
        .await?;
    s.wait(Duration::from_millis(600)).await?;
    put_scenario(s, "enchant", from, "minecraft:story/enchant_item").await?;
    s.session("Alpha")?.close(w).await?;
    // The server must have closed the menu, which returns what it holds, before the next
    // step clears the inventory.
    s.handled("Alpha").await?;

    // ---- brew -----------------------------------------------------------------------------
    s.quietly("clear Alpha").await?;
    s.quietly("setblock 4 -60 2 minecraft:brewing_stand")
        .await?;
    s.quietly("give Alpha minecraft:potion[potion_contents={potion:\"minecraft:water\"}] 3")
        .await?;
    s.quietly("give Alpha minecraft:nether_wart").await?;
    s.quietly("give Alpha minecraft:blaze_powder").await?;
    let from = s.session("Alpha")?.mark();
    s.quietly("tp Alpha 4.5 -60 3.5 0 180").await?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(4, -60, 2),
            1,
            [0.5, 1.0, 0.5],
        )
        .await?;
    let w = opened(s, "brew: the stand's menu", from).await?;
    // The three bottles, the nether wart and the blaze powder, from the hotbar.
    for slot in 32..=36 {
        s.session("Alpha")?
            .click(&blind(w, slot, 0, ClickType::QuickMove))
            .await?;
    }
    // A brew takes 400 ticks, in which the open menu reports its progress every tick: it
    // never falls quiet before the brew has ended, so the ticks are counted without
    // settling.
    s.handled("Alpha").await?;
    s.wait_server_ticks(BREW_TICKS).await?;
    // The first bottle only: the whole list is too long for one RCON answer.
    let item = s
        .quietly("data get block 4 -60 2 Items[0].components")
        .await?;
    anyhow::ensure!(
        item.contains("minecraft:awkward"),
        "brew: nothing brewed within {BREW_TICKS} ticks (first item: {item})"
    );
    s.session("Alpha")?
        .click(&blind(w, 0, 0, ClickType::Pickup))
        .await?;
    put_scenario(s, "brew", from, "minecraft:nether/brew_potion").await?;
    s.session("Alpha")?.close(w).await?;
    // The server must have closed the menu, which returns what it holds, before the next
    // step clears the inventory.
    s.handled("Alpha").await?;

    // ---- arrow (crossbow) -----------------------------------------------------------------
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:crossbow").await?;
    s.quietly("give Alpha minecraft:arrow 8").await?;
    let from = s.session("Alpha")?.mark();
    s.quietly("tp Alpha 0.5 -60 0.5 -90 0").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.session("Alpha")?.look(-90.0, 0.0).await?;
    for _ in 0..3 {
        // A full charge takes 25 ticks.
        charge_and_release(s, -90.0, -20.0, 35).await?;
        s.wait_server_ticks(10).await?;
        if !scenario_rows(
            s.session("Alpha")?.trace(),
            from,
            "minecraft:adventure/ol_betsy",
        )
        .is_empty()
        {
            break;
        }
        s.session("Alpha")?.set_carried_item(0).await?;
    }
    spawned(s, from, "minecraft:arrow", 1).await?;
    put_scenario(s, "arrow", from, "minecraft:adventure/ol_betsy").await?;

    // ---- trident --------------------------------------------------------------------------
    s.quietly("clear Alpha").await?;
    let from = s.session("Alpha")?.mark();
    s.quietly("summon minecraft:cow 3.5 -60 0.5 {NoAI:1b}")
        .await?;
    s.quietly("tp Alpha 0.5 -60 0.5 -90 0").await?;
    s.session("Alpha")?.look(-90.0, 17.0).await?;
    // Aimed at the frozen cow's centre (eye 1.62 up, 3 blocks east, centre 0.7 down):
    // a fresh trident per attempt, since a thrown one stays where it lands.
    for _ in 0..3 {
        s.quietly("give Alpha minecraft:trident").await?;
        s.session("Alpha")?.set_carried_item(0).await?;
        // A throw needs 10 ticks.
        charge_and_release(s, -90.0, 17.0, 20).await?;
        s.wait_server_ticks(20).await?;
        if !scenario_rows(
            s.session("Alpha")?.trace(),
            from,
            "minecraft:adventure/throw_trident",
        )
        .is_empty()
        {
            break;
        }
    }
    put_scenario(s, "trident", from, "minecraft:adventure/throw_trident").await?;
    s.quietly("kill @e[type=minecraft:cow]").await?;

    // ---- totem ----------------------------------------------------------------------------
    // No Resistance V: it would negate the fatal blow the totem must answer.
    s.quietly("effect clear Alpha minecraft:resistance").await?;
    s.quietly("item replace entity Alpha weapon.offhand with minecraft:totem_of_undying")
        .await?;
    let from = s.session("Alpha")?.mark();
    s.wait(Duration::from_millis(600)).await?;
    let damage_answer = s.quietly("damage Alpha 9999").await?;
    put_scenario(s, "totem", from, "minecraft:adventure/totem_of_undying")
        .await
        .with_context(|| format!("damage: {damage_answer}"))?;

    Ok(())
}

async fn triggers_report(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha"], OPTIONS)
        .unwrap()
        .with_quiet(QUIET);
    triggers(&mut s)
        .await
        .unwrap_or_else(|e| panic!("advancement triggers script failed: {e:#}"));
    s.finish().await.unwrap()
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn advancement_triggers() {
    log_to_stdout();
    let (paper, plank) = side_by_side(
        |started| {
            let world = tempfile::tempdir().unwrap();
            let server = Server::paper(&world.path().join("new")).unwrap();
            started.now();
            server.prepare().unwrap();
            runtime().block_on(triggers_report(&server))
        },
        || {
            let server = Server::plank_new().unwrap();
            server.prepare().unwrap();
            runtime().block_on(triggers_report(&server))
        },
    );
    assert_rows("advancement_triggers", &rows(&paper, &plank), &[]);
}

/// The update packets Alpha received since `from`.
fn updates_since(trace: &JoinTrace, from: usize) -> Vec<UpdateAdvancements> {
    trace
        .play_since_name(from, "minecraft:update_advancements")
        .filter_map(|packet| decode::<UpdateAdvancements>(packet).ok())
        .collect()
}

/// The system chat lines Alpha received since `from`.
fn chats_since(trace: &JoinTrace, from: usize) -> Vec<String> {
    trace
        .packets
        .iter()
        .skip(from)
        .filter(|packet| packet.state == State::Play)
        .filter(|packet| packet.name_for(trace.version) == "minecraft:system_chat")
        .filter_map(|packet| SystemMessage::from_body(&packet.body).ok())
        .map(|message| format!("chat {:?}", message.component))
        .collect()
}

/// `/advancement` command rows: the toast flag of a mass grant, a grant of a done
/// advancement, and the progress entries of newly visible advancements.
async fn command_scenarios(s: &mut Script<'_>) -> Result<()> {
    s.join("Alpha").await?;
    s.quietly("advancement revoke Alpha everything").await?;

    // `grant ... everything` is silent: the mass update carries no toasts.
    let from = s.session("Alpha")?.mark();
    s.quietly("advancement grant Alpha everything").await?;
    let toasts = {
        let trace = s.session("Alpha")?.trace();
        updates_since(trace, from)
            .iter()
            .map(|update| update.show_advancements.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    s.put("command: grant everything update toasts", toasts);

    // A grant of an advancement already done fails and changes nothing.
    s.quietly("advancement grant Alpha only minecraft:adventure/kill_a_mob minecraft:zombie")
        .await?;
    let from = s.session("Alpha")?.mark();
    s.quietly("advancement grant Alpha only minecraft:adventure/kill_a_mob")
        .await?;
    let value = {
        let trace = s.session("Alpha")?.trace();
        format!(
            "updates {} | {}",
            updates_since(trace, from).len(),
            chats_since(trace, from).join(" | ")
        )
    };
    s.put("command: already-done grant", value);

    // A newly visible advancement gets its (empty) progress entry in the same packet.
    s.quietly("advancement revoke Alpha everything").await?;
    let from = s.session("Alpha")?.mark();
    s.quietly("advancement grant Alpha only minecraft:story/root")
        .await?;
    let value = {
        let trace = s.session("Alpha")?.trace();
        let updates = updates_since(trace, from);
        let added: usize = updates.iter().map(|update| update.added.len()).sum();
        let progress: usize = updates.iter().map(|update| update.progress.len()).sum();
        let mut missing: Vec<String> = updates
            .iter()
            .flat_map(|update| {
                update
                    .added
                    .iter()
                    .filter(|added| !update.progress.iter().any(|entry| entry.id == added.id))
                    .map(|added| added.id.to_string())
            })
            .collect();
        missing.sort();
        format!(
            "added {added} progress {progress} missing [{}]",
            missing.join(", ")
        )
    };
    s.put("command: visibility progress", value);
    Ok(())
}

async fn commands_report(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha"], OPTIONS)
        .unwrap()
        .with_quiet(QUIET);
    command_scenarios(&mut s)
        .await
        .unwrap_or_else(|e| panic!("advancement commands script failed: {e:#}"));
    s.finish().await.unwrap()
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn advancement_commands() {
    log_to_stdout();
    let (paper, plank) = side_by_side(
        |started| {
            let world = tempfile::tempdir().unwrap();
            let server = Server::paper(&world.path().join("new")).unwrap();
            started.now();
            server.prepare().unwrap();
            runtime().block_on(commands_report(&server))
        },
        || {
            let server = Server::plank_new().unwrap();
            server.prepare().unwrap();
            runtime().block_on(commands_report(&server))
        },
    );
    assert_rows("advancement_commands", &rows(&paper, &plank), &[]);
}

/// The broadcast lines of a server's log since `Alpha` joined, without time and thread. The
/// rolled number is random, so it is masked.
fn broadcast_lines(log: &str) -> Vec<String> {
    log.lines()
        .filter_map(|line| line.find("System chat: ").map(|at| &line[at..]))
        .skip_while(|line| *line != "System chat: Alpha joined the game")
        .map(|line| {
            line.replace("rolled 5 (", "rolled N (")
                .replace("rolled 6 (", "rolled N (")
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// The last broadcast line of the console script.
const LAST_LINE: &str = "System chat: Alpha was killed";

async fn console_report(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha"], OPTIONS)
        .unwrap()
        .with_quiet(QUIET);
    s.join("Alpha").await.unwrap();
    for command in [
        "advancement revoke Alpha everything",
        "advancement grant Alpha only minecraft:story/mine_stone",
        "random roll 5..6",
        // Names that the answers carry as translations of their own.
        "effect give Alpha minecraft:speed 60",
        "item replace entity Alpha weapon.mainhand with minecraft:diamond_sword",
        "enchant Alpha minecraft:sharpness 3",
        "attribute Alpha minecraft:max_health base get",
        "kill Alpha",
    ] {
        s.quietly(command).await.unwrap();
    }
    // Paper writes its log from another thread: read it until the last line is there.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let lines = loop {
        let log = match server {
            Server::Paper(paper) => paper.log().unwrap(),
            Server::Plank(_) => String::from_utf8(PLANK_LOG.lock().unwrap().clone()).unwrap(),
        };
        let lines = broadcast_lines(&log);
        if lines.iter().any(|line| line == LAST_LINE) {
            break lines;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "waiting for {LAST_LINE:?} in the server log, got {lines:#?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    s.put("console: broadcast lines", lines.join("\n"));
    s.finish().await.unwrap()
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn advancement_console_lines() {
    log_to_stdout();
    let (paper, plank) = side_by_side(
        |started| {
            let world = tempfile::tempdir().unwrap();
            let server = Server::paper(&world.path().join("new")).unwrap();
            started.now();
            server.prepare().unwrap();
            runtime().block_on(console_report(&server))
        },
        || {
            let server = Server::plank_new().unwrap();
            server.prepare().unwrap();
            runtime().block_on(console_report(&server))
        },
    );
    assert_rows("advancement_console_lines", &rows(&paper, &plank), &[]);
}
