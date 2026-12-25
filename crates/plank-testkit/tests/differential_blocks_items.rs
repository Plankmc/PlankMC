//! Blocks and items against a throwaway Paper 26.3 and an in-process Plank, both
//! frozen and driven with `/tick step`: archaeology brushing and the chiseled
//! bookshelf / decorated pot (hand use, hoppers, comparators).
//!
//! * [`archaeology_brushing`]: a seeded suspicious sand is brushed from the
//!   `use_item_on` on, the accepted attempts of each held use inside one stepped run (a frozen
//!   server ticks its players by wall time, so the attempt after the run is refused and only
//!   sounds; the record ends on it and the release follows at one tick a second): the first
//!   attempt (elapsed tick 5) rolls the loot table and shows the item, stages advance, the
//!   tenth attempt drops the item (pickup delay 0), fires level event 3008 and
//!   turns the block to sand, and later attempts sound generic; a pig on the view
//!   ray and a range attribute of 1 both keep the brush from starting, and no dust
//!   particle packets are sent.
//! * [`bookshelf_and_pot`]: a book goes into the hit slot by hand and comes back
//!   out, a hopper below pulls it to a chest, a comparator reads the bookshelf's
//!   last slot, stones go into the pot by hand (positive wobble, fill pitch) and by
//!   the hopper above, a wrong item wobbles it negative, the inserts award their
//!   used statistics (read off scoreboard objectives), and a hand click unpacks a
//!   loot pot's table.
//! * [`cauldrons`]: buckets and bottles in and out of every cauldron kind (with the
//!   under-water refusal for lava and powder snow), and washing dyed leather, a
//!   banner and a dyed shulker box in water, one level at a time.
//! * [`compass_lodestone_26_3`] and [`compass_lodestone_26_4`]: a compass bound to a
//!   lodestone by hand, a stack of two leaving a bound compass in the inventory, a
//!   click on stone, and the target cleared once the lodestone is removed.
//! * [`sign_editor_lock_26_3`] and [`sign_editor_lock_26_4`]: a sign's editor right
//!   released once its editor is teleported away, so another player can dye the sign
//!   and open its editor.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_blocks_items::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use plank_protocol::packets::play::{InteractionHand, PlayerAction, PlayerActionKind};
use plank_protocol::types::VarInt;
use plank_testkit::interaction::face_centre;
use plank_testkit::inventory_cases::{Report, side_by_side};
use plank_testkit::tick_cases::{
    Kind, Marks, RenderExtras, RenderOptions, TickScript, TickServer, TickSetup, block_entity_text,
    chunks_of, saved_block_entity,
};
use plank_types::BlockPos;

const ALPHA: &str = "Alpha";
const BRAVO: &str = "Bravo";
/// How long a join's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);
/// How long [`brush_run`] waits for its sounds.
const BRUSH_MAX: Duration = Duration::from_secs(90);

/// Face ids on the wire.
const SOUTH: u8 = 3;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_operators(&[ALPHA])
}

/// A script: runs on a started server and returns its rows.
type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

/// Starts a server of `kind` with `setup`, runs `script` on it and stops it.
fn run(kind: Kind, setup: &TickSetup, script: Script, started: Option<&dyn Fn()>) -> Report {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let report = runtime().block_on(script(&server));
    let stopped = server.stop();
    let report = report.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    report
}

/// Runs `script` on Paper and, at the same time, on Plank (once Paper is up) and fails with
/// every differing row. Both reports must hold every row named in `required`, with a value: a
/// row that no script puts on its report, or that finds nothing on either server, would be
/// equal on both sides and compare nothing. No required row is expected to be empty.
fn differential(test: &str, setup: &TickSetup, script: Script, required: &[&str]) {
    let t0 = Instant::now();
    let (paper, plank) = side_by_side(
        |started| run(Kind::Paper, setup, script, Some(&|| started.now())),
        || run(Kind::Plank, setup, script, None),
    );
    let paper_rows: BTreeMap<&str, &str> = paper
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let plank_rows: BTreeMap<&str, &str> = plank
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let mut problems: Vec<String> = Vec::new();
    for label in paper_rows.keys().chain(plank_rows.keys()) {
        let (a, b) = (paper_rows.get(label), plank_rows.get(label));
        if a != b {
            problems.push(format!(
                "{label}:\n  Paper: {}\n  Plank: {}",
                a.map_or("(none)", |v| *v),
                b.map_or("(none)", |v| *v)
            ));
        }
    }
    for label in required {
        for (name, rows) in [("Paper", &paper_rows), ("Plank", &plank_rows)] {
            match rows.get(label) {
                None => problems.push(format!("{label}: {name} reported no such row")),
                Some(&value @ ("" | "-" | "none")) => {
                    problems.push(format!("{label}: {name} found nothing ({value:?})"));
                }
                Some(_) => {}
            }
        }
    }
    problems.sort();
    problems.dedup();
    println!(
        "{test}: Paper {} rows, Plank {} rows, {} differences, {:.1} s",
        paper.rows.len(),
        plank.rows.len(),
        problems.len(),
        t0.elapsed().as_secs_f64()
    );
    assert!(
        problems.is_empty(),
        "{test}: {} differences\n\n{}",
        problems.len(),
        problems.join("\n\n")
    );
}

/// Joins both players on the flat world, frozen, and aims them north.
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut s = TickScript::start(server, &[ALPHA, BRAVO]).await?;
    s.set_options(RenderOptions {
        pitch: false,
        ..RenderOptions::default()
    });
    s.set_extras(RenderExtras {
        menus: true,
        items: true,
        ..RenderExtras::default()
    });
    s.settle_chunks(CHUNK_QUIET).await?;
    s.commands(&[
        "gamemode survival Alpha",
        "gamemode survival Bravo",
        "tp Alpha 0.5 -60 2.5 180 0",
        "tp Bravo 2.5 -60 2.5 180 0",
        "time set 6000",
        "difficulty peaceful",
    ])
    .await?;
    s.session(ALPHA)?.look(180.0, 30.0).await?;
    s.session(BRAVO)?.look(180.0, 30.0).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    Ok(s)
}

/// Puts one saved block entity row for `pos` on the report.
async fn saved_row(s: &mut TickScript<'_>, label: &str, pos: BlockPos) {
    let records = s.saved(&chunks_of(&[pos])).await.expect("saved chunks");
    match saved_block_entity(&records, pos) {
        Some(entity) => s.put(label, block_entity_text(entity)),
        None => s.put(label, "-"),
    }
}

const SAND: BlockPos = BlockPos::new(0, -60, 0);

/// Alpha starts brushing [`SAND`] and the game runs `ticks` game ticks in one stretch, all
/// recorded as `label` until Bravo has heard `sounds` brushing sounds: those of the stepped
/// ticks and the one of the next attempt, which comes after them.
///
/// A frozen server keeps ticking its players by wall time, and the brush tries at every tenth
/// tick of its use (`BrushItem.onUseTick`). After the stretch the next attempt is a few ticks
/// away: the cooldown refuses it (the game time stands still) and only its sound shows. A
/// record that closes on quiet leaves about a tenth of a second between that sound and the
/// attempt after it, too little for a release sent then. So the record ends on the sound
/// itself, with a whole period before the next attempt, and at a lower tick rate, which keeps
/// that period longer than the record's quiet window.
async fn brush_run(s: &mut TickScript<'_>, label: &str, ticks: u32, sounds: usize) -> Result<()> {
    s.commands(&["tick rate 5"]).await?;
    let marks = s.begin();
    let heard_from = s.session(BRAVO)?.mark();
    s.session(ALPHA)?
        .use_item_on(InteractionHand::MainHand, SAND, SOUTH, face_centre(SOUTH))
        .await?;
    s.handled(ALPHA).await?;
    s.commands(&[&format!("tick step {ticks}")]).await?;
    let deadline = Instant::now() + BRUSH_MAX;
    loop {
        let heard = s
            .session(BRAVO)?
            .trace()
            .packets
            .get(heard_from..)
            .unwrap_or_default()
            .iter()
            .filter(|packet| packet.name() == "minecraft:sound")
            .count();
        if heard >= sounds {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "{label}: Bravo heard {heard} of {sounds} brushing sounds"
        );
        s.wait(Duration::from_millis(100)).await?;
    }
    s.end(label, &marks).await?;
    Ok(())
}

/// Sends Alpha's release of the brush and returns once the server has handled it, at one tick a
/// second so that no attempt of the use can come first ([`brush_run`] leaves most of a period).
/// The record the caller began at its marks holds what the release brought; the tick rate is
/// back to 20 afterwards.
async fn release_brush(s: &mut TickScript<'_>) -> Result<Marks> {
    s.commands(&["tick rate 1"]).await?;
    let marks = s.begin();
    release(s).await?;
    s.commands(&["tick rate 20"]).await?;
    Ok(marks)
}

/// Alpha releases the item it uses, and the server handles that before anything else runs.
async fn release(s: &mut TickScript<'_>) -> Result<()> {
    s.session(ALPHA)?
        .send(&PlayerAction {
            action: PlayerActionKind::ReleaseUseItem,
            pos: SAND,
            face: 0,
            sequence: VarInt(0),
        })
        .await?;
    s.handled(ALPHA).await
}

/// Brushing a seeded suspicious sand to completion.
async fn archaeology_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:brush 1",
        "setblock 0 -60 0 minecraft:suspicious_sand{LootTable:\"minecraft:archaeology/desert_pyramid\",LootTableSeed:42L}",
    ])
    .await?;
    s.steps("settle", 5).await?;

    // The use and the ticks it lives through stay in ONE stepped run: inside
    // `tick step n` the player ticks exactly once per game tick, while between
    // steps the frozen server keeps ticking it and the brush would advance by
    // wall time (see `brush_run`). The first attempt lands at elapsed tick 5
    // and the refused one at 15; the use is then released for the saved check
    // below, and a fresh use brushes the remaining nine attempts to completion
    // (the tenth accepted brush drops the item, fires level event 3008 and
    // turns the block to sand; later attempts brush plain sand, the generic
    // sound: three in the run and one after it).
    brush_run(&mut s, "brush first", 10, 2).await?;
    let marks = release_brush(&mut s).await?;
    s.run_ticks_since("release first", 2, &marks).await?;
    // The saved block entity now holds the rolled item and no loot table.
    {
        let records = s.saved(&chunks_of(&[SAND])).await?;
        let entity = saved_block_entity(&records, SAND).expect("a brushable block entity");
        ensure!(
            entity.compound("item").is_some(),
            "the first brush rolled the item: {entity:?}"
        );
        ensure!(
            entity.string("LootTable").is_none(),
            "the loot table is forgotten: {entity:?}"
        );
        s.put(
            "saved brushable after first brush".to_owned(),
            block_entity_text(entity),
        );
    }
    // Let the first brush's cooldown expire well before the next use (its
    // reset time is 40 ticks after it, the count still held): the first
    // attempt of the next use then never sits on the cooldown boundary.
    s.steps("brush cooldown", 15).await?;
    brush_run(&mut s, "brush complete", 120, 13).await?;
    let marks = release_brush(&mut s).await?;
    s.end("release", &marks).await?;
    s.run_ticks("reset", 70).await?;
    let states = s.saved_states(&[SAND]).await?;
    s.put(
        "saved sand state".to_owned(),
        states.get(&SAND).cloned().unwrap_or_default(),
    );
    // The dropped archaeology item keeps the default pickup delay of 0.
    let entities = s.saved_entity_list(&chunks_of(&[SAND])).await?;
    let delay = entities
        .iter()
        .find(|e| e.string("id") == Some("minecraft:item"))
        .and_then(|e| e.short("PickupDelay"))
        .map_or_else(|| "none".to_owned(), |v| v.to_string());
    s.put("dropped item pickup delay".to_owned(), delay);

    // A pig on the view ray: the brush never starts, the block is untouched.
    s.commands(&[
        "setblock 0 -60 0 minecraft:suspicious_sand{LootTable:\"minecraft:archaeology/desert_pyramid\",LootTableSeed:42L}",
        "summon minecraft:pig 0.5 -60 1.5 {Silent:1b,NoAI:1b}",
    ])
    .await?;
    s.steps("settle pig", 3).await?;
    s.use_on_step_handled("brush behind pig", ALPHA, SAND, SOUTH)
        .await?;
    s.steps("brush behind pig ticks", 15).await?;
    saved_row(&mut s, "saved brushable behind pig", SAND).await;
    let marks = s.begin();
    release(&mut s).await?;
    s.end("release pig", &marks).await?;

    // The range attribute at 1: the sand is out of reach, the brush never starts.
    // The killed pig's porkchop is thrown at random (up to 0.1 a tick along x and z). The
    // sand stops a throw straight at it, within Alpha's reach, but a diagonal one can pass
    // beside the block and end out of reach, so one server's Alpha takes it and the other's
    // does not: it keeps its hop and falls where the pig stood.
    let answers = s.commands(&[
        "kill @e[type=minecraft:pig]",
        "execute as @e[type=minecraft:item,nbt={Item:{id:\"minecraft:porkchop\"}}] run data merge entity @s {Motion:[0.0d,0.2d,0.0d]}",
        "attribute Alpha minecraft:block_interaction_range base set 1",
    ])
    .await?;
    ensure!(
        answers[1].starts_with("Modified entity data"),
        "no porkchop to drop in place: {answers:?}"
    );
    s.steps("settle range", 2).await?;
    s.use_on_step_handled("brush out of range", ALPHA, SAND, SOUTH)
        .await?;
    s.steps("brush out of range ticks", 15).await?;
    saved_row(&mut s, "saved brushable out of range", SAND).await;
    let marks = s.begin();
    release(&mut s).await?;
    s.end("release range", &marks).await?;

    // The server sends no brush dust particles (the client draws its own).
    let sent = s
        .session(ALPHA)?
        .trace()
        .play_since_name(0, "minecraft:level_particles")
        .count();
    s.put("brush particle packets".to_owned(), sent.to_string());
    s.finish().await
}

const SHELF: BlockPos = BlockPos::new(0, -60, 0);
const COMPARATOR: BlockPos = BlockPos::new(1, -60, 0);
const POT: BlockPos = BlockPos::new(2, -60, 0);
const LOOT_POT: BlockPos = BlockPos::new(3, -60, 0);
const CHEST: BlockPos = BlockPos::new(0, -62, 0);
const HOPPER_ABOVE: BlockPos = BlockPos::new(2, -59, 0);

/// The bookshelf and the pot by hand and by hopper.
async fn bookshelf_and_pot_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:book 2",
        "give Alpha minecraft:stone 3",
        "give Alpha minecraft:dirt 1",
        "setblock 0 -60 0 minecraft:chiseled_bookshelf[facing=south]",
        "setblock 1 -60 0 minecraft:comparator[facing=east]",
        "setblock 2 -60 0 minecraft:decorated_pot[facing=south]",
        "setblock 0 -61 0 minecraft:hopper[facing=down]",
        "setblock 0 -62 0 minecraft:chest",
        "setblock 2 -59 0 minecraft:hopper[facing=down]{Items:[{Slot:0b,id:\"minecraft:stone\",count:5}]}",
        "setblock 3 -60 0 minecraft:decorated_pot[facing=south]{LootTable:\"minecraft:archaeology/desert_pyramid\",LootTableSeed:42L}",
        "scoreboard objectives add usedbook minecraft.used:minecraft.book",
        "scoreboard objectives add usedstone minecraft.used:minecraft.stone",
    ])
    .await?;
    s.steps("settle", 5).await?;

    // A book into the centre slot (slot 4) by hand; the comparator reads 5.
    s.use_on_step_handled("put book", ALPHA, SHELF, SOUTH)
        .await?;
    s.steps("after put", 2).await?;
    saved_row(&mut s, "saved shelf after put", SHELF).await;

    // The hopper below pulls the book out and pushes it into the chest.
    s.steps("hopper pull", 24).await?;
    saved_row(&mut s, "saved shelf after pull", SHELF).await;
    saved_row(&mut s, "saved chest after pull", CHEST).await;
    let states = s.saved_states(&[SHELF, COMPARATOR]).await?;
    s.put(
        "saved shelf+comparator after pull".to_owned(),
        format!("{} | {}", states[&SHELF], states[&COMPARATOR]),
    );

    // A book in by hand again and out by hand (the held book stays, the shelf's
    // returns to the inventory).
    s.use_on_step_handled("put book again", ALPHA, SHELF, SOUTH)
        .await?;
    s.steps("after put again", 2).await?;
    s.use_on_step_handled("take book", ALPHA, SHELF, SOUTH)
        .await?;
    s.steps("after take", 2).await?;

    // Stone into the pot by hand twice, then a dirt refusal.
    s.session(ALPHA)?.set_carried_item(1).await?;
    s.use_on_step_handled("pot insert 1", ALPHA, POT, SOUTH)
        .await?;
    s.steps("after pot insert 1", 1).await?;
    s.use_on_step_handled("pot insert 2", ALPHA, POT, SOUTH)
        .await?;
    s.steps("after pot insert 2", 1).await?;
    s.session(ALPHA)?.set_carried_item(2).await?;
    s.use_on_step_handled("pot dirt refusal", ALPHA, POT, SOUTH)
        .await?;
    s.steps("after refusal", 1).await?;

    // The hopper above pushes its stones into the pot.
    s.steps("hopper push", 24).await?;
    saved_row(&mut s, "saved pot at end", POT).await;
    saved_row(&mut s, "saved hopper above at end", HOPPER_ABOVE).await;
    saved_row(&mut s, "saved shelf at end", SHELF).await;

    // A hand click on the loot pot unpacks its table (with no player as looter).
    s.session(ALPHA)?.set_carried_item(0).await?;
    s.use_on_step_handled("loot pot click", ALPHA, LOOT_POT, SOUTH)
        .await?;
    s.steps("after loot pot", 2).await?;
    // What the pot holds in memory: the saved row below may still hold the loot table.
    let live = s.query("data get block 3 -60 0 item")?;
    s.put("loot pot item", live);
    saved_row(&mut s, "saved loot pot", LOOT_POT).await;

    // The used statistics the inserts awarded, read back off the scoreboard.
    for (label, objective) in [
        ("used book score", "usedbook"),
        ("used stone score", "usedstone"),
    ] {
        let answer = s.query(&format!("scoreboard players get Alpha {objective}"))?;
        let score = answer
            .split_whitespace()
            .filter_map(|word| word.parse::<i32>().ok())
            .next_back()
            .map_or_else(|| "?".to_owned(), |value| value.to_string());
        s.put(label.to_owned(), score);
    }
    s.finish().await
}

const LODESTONE: BlockPos = BlockPos::new(0, -60, 0);

/// A compass binds to a lodestone by hand (the lock sound and the held stack's new tracker),
/// a stack of two leaves a bound compass in the inventory, another block binds nothing, and a
/// tracked compass loses its target when its lodestone is removed (the next tick's slot
/// update).
async fn compass_lodestone_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:compass 1",
        "setblock 0 -60 0 minecraft:lodestone",
    ])
    .await?;
    s.steps("settle", 2).await?;
    // One compass: the held stack itself becomes the bound compass.
    s.use_on_step_handled("bind one", ALPHA, LODESTONE, SOUTH)
        .await?;
    s.steps("after bind one", 2).await?;
    // A stack of two: one is used and a bound compass goes to the inventory (slot 2).
    s.commands(&["give Alpha minecraft:compass 2"]).await?;
    s.session(ALPHA)?.set_carried_item(1).await?;
    s.use_on_step_handled("bind stacked", ALPHA, LODESTONE, SOUTH)
        .await?;
    s.steps("after bind stacked", 2).await?;
    // Another block: the compass is not bound there.
    s.commands(&["setblock 1 -60 0 minecraft:stone"]).await?;
    s.session(ALPHA)?.set_carried_item(0).await?;
    s.use_on_step_handled("compass on stone", ALPHA, BlockPos::new(1, -60, 0), SOUTH)
        .await?;
    s.steps("after stone", 2).await?;
    // The lodestone is gone: the inventory tick clears both targets, and the slot updates
    // follow with the next tick's broadcast.
    s.commands(&["setblock 0 -60 0 minecraft:air"]).await?;
    s.steps("after lodestone removal", 3).await?;
    s.finish().await
}

fn compass_lodestone_run(
    server: &TickServer,
) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(compass_lodestone_script(server))
}

const CAULDRON: BlockPos = BlockPos::new(0, -60, 0);

const SIGN: BlockPos = BlockPos::new(0, -60, 0);

/// Clicks the sign with `who` and returns how many `open_sign_editor` packets they got.
async fn click_sign(s: &mut TickScript<'_>, who: &str, label: &str) -> Result<usize> {
    let index = s
        .players()
        .iter()
        .position(|player| player.name == who)
        .expect("the player");
    let marks = s.begin();
    let mark = marks[index];
    let sequence = s
        .session(who)?
        .use_item_on(InteractionHand::MainHand, SIGN, SOUTH, [0.5, 0.5, 1.0])
        .await?;
    // Bravo is no operator, so the script's own query is not there for it.
    s.acked(who, mark, sequence).await?;
    s.end(label, &marks).await?;
    Ok(s.session(who)?
        .trace()
        .play_since_name(mark, "minecraft:open_sign_editor")
        .count())
}

/// A sign's editor right is released when its editor moves out of range (the sign block
/// entity's tick): another player may then dye the sign and open its editor.
async fn sign_editor_lock_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    s.commands(&[
        "setblock 0 -60 0 minecraft:oak_sign[rotation=0]",
        "item replace entity Bravo hotbar.0 with minecraft:red_dye",
    ])
    .await?;
    s.steps("settle", 2).await?;
    // Alpha opens the editor and holds the sign.
    ensure!(
        click_sign(&mut s, ALPHA, "Alpha opens").await? == 1,
        "Alpha opened no editor"
    );
    s.steps("after Alpha opens", 2).await?;
    // Alpha moves far away: the sign's tick clears the stale claim.
    s.commands(&["tp Alpha 20 -60 20"]).await?;
    s.steps("after tp", 3).await?;
    // Bravo dyes the sign: allowed once the claim is gone.
    s.session(BRAVO)?.set_carried_item(0).await?;
    click_sign(&mut s, BRAVO, "Bravo dyes").await?;
    s.steps("after dye", 2).await?;
    // And Bravo may open the editor.
    let editors = click_sign(&mut s, BRAVO, "Bravo opens").await?;
    s.steps("after Bravo opens", 2).await?;
    ensure!(
        editors == 1,
        "Bravo opened no editor: the stale claim stayed ({editors})"
    );
    s.finish().await
}

fn sign_editor_lock_run(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(sign_editor_lock_script(server))
}

/// Puts the cauldron's saved state on the report.
async fn cauldron_state(s: &mut TickScript<'_>, label: &str) {
    let states = s.saved_states(&[CAULDRON]).await.expect("saved cauldron");
    s.put(label, states.get(&CAULDRON).cloned().unwrap_or_default());
}

/// Cauldrons by hand: a water bucket in and out, a glass bottle out of level 1, a
/// water bottle in, lava in and out, lava refused under water, powder snow in, and
/// water washing dyed leather, a banner layer and a dyed shulker box.
async fn cauldrons_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:water_bucket 1",
        "setblock 0 -60 0 minecraft:cauldron",
    ])
    .await?;
    s.steps("settle", 5).await?;

    s.use_on_step_handled("water bucket in", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after water bucket in", 2).await?;
    cauldron_state(&mut s, "saved after water in").await;

    s.use_on_step_handled("bucket out", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after bucket out", 2).await?;
    cauldron_state(&mut s, "saved after bucket out").await;

    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:glass_bottle 1",
        "setblock 0 -60 0 minecraft:water_cauldron[level=1]",
    ])
    .await?;
    s.steps("settle bottle", 2).await?;
    s.use_on_step_handled("bottle out", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after bottle out", 2).await?;
    cauldron_state(&mut s, "saved after bottle out").await;

    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:potion[minecraft:potion_contents={potion:\"minecraft:water\"}] 1",
    ])
    .await?;
    s.steps("settle potion", 2).await?;
    s.use_on_step_handled("potion in", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after potion in", 2).await?;
    cauldron_state(&mut s, "saved after potion in").await;

    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:bucket 1",
        "setblock 0 -60 0 minecraft:lava_cauldron",
    ])
    .await?;
    s.steps("settle lava", 2).await?;
    s.use_on_step_handled("lava bucket out", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after lava out", 2).await?;
    cauldron_state(&mut s, "saved after lava out").await;

    // A lava bucket under water is consumed with no change.
    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:lava_bucket 1",
        "setblock 0 -60 0 minecraft:cauldron",
        "setblock 0 -59 0 minecraft:water",
    ])
    .await?;
    s.steps("settle under water", 2).await?;
    s.use_on_step_handled("lava under water", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after lava under water", 2).await?;
    cauldron_state(&mut s, "saved after lava under water").await;

    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:powder_snow_bucket 1",
        "setblock 0 -59 0 minecraft:air",
    ])
    .await?;
    s.steps("settle powder", 2).await?;
    s.use_on_step_handled("powder in", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after powder in", 2).await?;
    cauldron_state(&mut s, "saved after powder in").await;

    // Washing: dyed leather, a banner layer, a dyed shulker box. No sound, one level.
    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:leather_chestplate[minecraft:dyed_color=255] 1",
        "setblock 0 -60 0 minecraft:water_cauldron[level=2]",
    ])
    .await?;
    s.steps("settle leather", 2).await?;
    s.use_on_step_handled("wash leather", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after leather", 2).await?;
    cauldron_state(&mut s, "saved after leather").await;

    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:white_banner[minecraft:banner_patterns=[{pattern:\"minecraft:border\",color:\"red\"}]] 1",
        "setblock 0 -60 0 minecraft:water_cauldron[level=2]",
    ])
    .await?;
    s.steps("settle banner", 2).await?;
    s.use_on_step_handled("wash banner", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after banner", 2).await?;
    cauldron_state(&mut s, "saved after banner").await;

    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:red_shulker_box 1",
        "setblock 0 -60 0 minecraft:water_cauldron[level=1]",
    ])
    .await?;
    s.steps("settle shulker", 2).await?;
    s.use_on_step_handled("wash shulker", ALPHA, CAULDRON, SOUTH)
        .await?;
    s.steps("after shulker", 2).await?;
    cauldron_state(&mut s, "saved after shulker").await;
    s.finish().await
}

fn cauldrons_run(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(cauldrons_script(server))
}

fn archaeology_run(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(archaeology_script(server))
}

/// A dyed bundle throws its contents while it is used: the one dirt leaves the bundle (the
/// contents become empty) and lies in the world as an item entity.
async fn dyed_bundle_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    s.commands(&[
        "clear Alpha",
        r#"give Alpha minecraft:red_bundle[minecraft:bundle_contents=[{id:"minecraft:dirt",count:1}]] 1"#,
    ])
    .await?;
    s.steps("settle bundle", 3).await?;
    let marks = s.begin();
    s.session(ALPHA)?
        .use_item(InteractionHand::MainHand, 180.0, 0.0)
        .await?;
    s.end("use bundle", &marks).await?;
    s.steps("throw", 5).await?;
    let marks = s.begin();
    s.session(ALPHA)?
        .send(&PlayerAction {
            action: PlayerActionKind::ReleaseUseItem,
            pos: BlockPos::new(0, -60, 0),
            face: 0,
            sequence: VarInt(0),
        })
        .await?;
    s.end("release bundle", &marks).await?;
    let rows = s
        .commands(&[
            r#"data get entity Alpha Inventory[0].components."minecraft:bundle_contents""#,
            "data get entity @e[type=item,limit=1] Item.id",
            "data get entity @e[type=item,limit=1] Item.count",
        ])
        .await?;
    for (i, row) in rows.iter().enumerate() {
        s.put(format!("row {i}"), row.clone());
    }
    s.finish().await
}

fn dyed_bundle_run(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(dyed_bundle_script(server))
}

fn bookshelf_and_pot_run(
    server: &TickServer,
) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(bookshelf_and_pot_script(server))
}

/// The rows each script reads from the saved world or asks the server for.
const ARCHAEOLOGY_ROWS: &[&str] = &[
    "saved brushable after first brush",
    "saved sand state",
    "dropped item pickup delay",
    "saved brushable behind pig",
    "saved brushable out of range",
    "brush particle packets",
];
const BOOKSHELF_AND_POT_ROWS: &[&str] = &[
    "saved shelf after put",
    "saved shelf after pull",
    "saved chest after pull",
    "saved shelf+comparator after pull",
    "saved pot at end",
    "saved hopper above at end",
    "saved shelf at end",
    "loot pot item",
    "saved loot pot",
    "used book score",
    "used stone score",
];
const CAULDRON_ROWS: &[&str] = &[
    "saved after water in",
    "saved after bucket out",
    "saved after bottle out",
    "saved after potion in",
    "saved after lava out",
    "saved after lava under water",
    "saved after powder in",
    "saved after leather",
    "saved after banner",
    "saved after shulker",
];
const DYED_BUNDLE_ROWS: &[&str] = &["row 0", "row 1", "row 2"];

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn archaeology_brushing() {
    differential(
        "archaeology_brushing",
        &setup(),
        archaeology_run,
        ARCHAEOLOGY_ROWS,
    );
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn bookshelf_and_pot() {
    differential(
        "bookshelf_and_pot",
        &setup(),
        bookshelf_and_pot_run,
        BOOKSHELF_AND_POT_ROWS,
    );
}

/// Cauldrons by hand against Paper (see the module documentation).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn cauldrons() {
    differential("cauldrons", &setup(), cauldrons_run, CAULDRON_ROWS);
}

fn setup_26_4() -> TickSetup {
    TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..setup()
    }
}

/// Archaeology brushing against Paper 26.4.
#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn archaeology_brushing_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    differential(
        "archaeology_brushing_26_4",
        &setup_26_4(),
        archaeology_run,
        ARCHAEOLOGY_ROWS,
    );
}

/// The bookshelf and pot against Paper 26.4.
#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn bookshelf_and_pot_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    differential(
        "bookshelf_and_pot_26_4",
        &setup_26_4(),
        bookshelf_and_pot_run,
        BOOKSHELF_AND_POT_ROWS,
    );
}

/// A compass on a lodestone in 26.3.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn compass_lodestone_26_3() {
    differential(
        "compass_lodestone_26_3",
        &setup(),
        compass_lodestone_run,
        &[],
    );
}

/// A compass on a lodestone in 26.4.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn compass_lodestone_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..setup()
    };
    differential("compass_lodestone_26_4", &setup, compass_lodestone_run, &[]);
}

/// A stale sign editor claim in 26.3.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sign_editor_lock_26_3() {
    differential("sign_editor_lock_26_3", &setup(), sign_editor_lock_run, &[]);
}

/// A stale sign editor claim in 26.4.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sign_editor_lock_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..setup()
    };
    differential("sign_editor_lock_26_4", &setup, sign_editor_lock_run, &[]);
}

/// A dyed bundle's throw against Paper (see the module documentation).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dyed_bundle_throws_its_contents() {
    differential(
        "dyed_bundle_throws_its_contents",
        &setup(),
        dyed_bundle_run,
        DYED_BUNDLE_ROWS,
    );
}
