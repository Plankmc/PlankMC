//! M7 W5-R: items, the player inventory and containers on Plank and on a throwaway Paper 26.3,
//! driven by the same scripts (M7+M8 design §3 W5, §4; research `items-inventories.md` §7.2,
//! spikes S4 and S5).
//!
//! Each test runs one script against an in-process Plank and, at the same time, against a
//! throwaway Paper (flat, offline, spawn protection off) and compares what every player
//! received after each step, as normalised lines (`plank_testkit::inventory_cases`): stacks
//! decoded with `plank-items` (patches as maps), `stateId`s exact, entity ids by role, sound
//! seeds and pitches ignored, Paper's repeated lid events shown once per change.
//!
//! * [`inventory_differential`]: window 0. Creative slots (valid, over-sized, out of range,
//!   creative drop), pick block, survival clicks (pickup all/half/one, quick move between the
//!   hotbar, the main inventory and the armor slots, swaps with the hotbar and the off-hand,
//!   double click, throw one/all, clicks outside the window, a stale state id, a wrong carried
//!   prediction, invalid indices, clone in survival), the 2x2 grid (result, take, shift-craft,
//!   close with items), the hand swap, the held slot and what an observer sees (equipment,
//!   entity event 55, swings), Q / Ctrl+Q drops and their pickup, two drops that Paper merges,
//!   predicted clicks on stacks with deep components (Paper resends a slot whose `plank-items`
//!   hash differs from vanilla's: open item O1), an item sub-predicate in `/clear`, the invalid
//!   held slot kick and the drop kick (the 20th drop in a tick).
//! * [`containers_differential`]: chests (single, double, trapped), barrel, shulker box,
//!   dispenser, dropper, hopper and ender chest: opening (sound, lid, Paper's off-hand slot),
//!   clicks and quick moves both ways, swaps (Paper's off-hand resend), throws, closing,
//!   opening a menu while another is open (no `container_close`, spike S4), two viewers, a
//!   locked chest, a blocked chest, a spectator, a chest removed while open, a furnace (M9b
//!   D30), also with a block in hand (the menu opens: nothing is placed), a spear's swing, a
//!   seeded loot-table chest (the rolled contents are compared), the stonecutter, smithing
//!   table and loom (their menus open on both), a stonecutter shift-click into a nearly full
//!   inventory (the part that does not fit drops) and dying with a crafting table open and
//!   diamonds on the cursor (both drop at the death spot). Then the saved-state cross-load: Paper saves a
//!   player
//!   (inventory, equipment, ender items, selected slot, recipe book) and containers, Plank
//!   loads them and must send the same join and open packets, Plank saves after changing
//!   them and Paper must read back what Plank showed; undecodable ("locked", D19) stacks stay
//!   byte-identical on disk and in Paper's packets.
//! * [`mount_screens_differential`]: a sneaking use of a tame horse and of a tame nautilus
//!   opens their inventory screens.
//!
//! Drags (`QUICK_CRAFT`) are not scripted: the vanilla client's packet sequence for them is
//! open item O1 (a real-client capture), and the scripted client does not invent one.
//! Clicks are mostly "blind" (no prediction), so the server's answer shows every slot it
//! changed; a few predict the result, so a hash mismatch would show as a resend.
//!
//! Where Paper and Plank differ on purpose, [`KNOWN_ITEMS`] and [`KNOWN_CONTAINERS`] pin both
//! values with the reason, so a change on either side is noticed.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_inventory::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Each script is one linear sequence of steps.
#![allow(clippy::too_many_lines)]

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, ClickType, ContainerButtonClick, Interact, InteractionHand, MountScreenOpen,
};
use plank_protocol::types::{LpVec3, VarInt, direction};
use plank_protocol::{State, decode_exact};
use plank_testkit::interaction::Click;
use plank_testkit::inventory_cases::{
    Expect, Kind, Known, Marks, Options, PICKUP_WAIT, Report, Row, STONE_FLOOR, Script, Server,
    assert_rows, blind, rows, side_by_side,
};
use plank_testkit::stacks::stack;
use plank_testkit::world_scan;
use plank_types::{BlockPos, Vec3, offline_uuid};

/// Player feet height on the classic flat world (grass top at -61).
const FLOOR: i32 = -60;
/// The quiet period of the container scripts. Measured on the QA host (T1): the longest wait
/// between two rendered packets of one step was 248 ms on Paper (the chest close sound and
/// the 5-tick viewer recheck) and 200 ms on Plank, every other wait at most 50 ms; this
/// leaves four ticks of margin. The window 0 script keeps the default 700 ms: Paper once
/// waited 452 ms between two packets of a set-up step right after Charlie rejoined far from
/// the spawn (chunk loading).
const CONTAINER_QUIET: Duration = Duration::from_millis(450);

/// Prints the in-process server's log with the test output (once per test binary).
fn log_to_stdout() {
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_test_writer()
        .try_init();
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// One recorded step: `$who` acts (`|p| future` on its session), everyone's packets are
/// recorded under `$label`; with a duration, that much time passes first (pickups).
macro_rules! step {
    ($s:ident, $label:expr, $who:expr, |$p:ident| $body:expr) => {
        step!($s, $label, $who, Duration::ZERO, |$p| $body)
    };
    ($s:ident, $label:expr, $who:expr, $wait:expr, |$p:ident| $body:expr) => {{
        let marks = $s.begin();
        let before = $s.sequence($who)?;
        {
            let $p = $s.session($who)?;
            $body.await?;
        }
        $s.handled_since($who, before).await?;
        if $wait > Duration::ZERO {
            $s.wait($wait).await?;
        }
        $s.end($label, &marks).await?;
    }};
}

/// A container script for `players` on `server` ([`CONTAINER_QUIET`]).
fn container_script<'a>(server: &'a Server, players: &[&'static str]) -> Script<'a> {
    Script::new(server, players, Options::default())
        .unwrap()
        .with_quiet(CONTAINER_QUIET)
}

/// Runs `script`; an error becomes an `error` row (and the rest of the script is skipped),
/// so the rows recorded so far are still compared.
async fn run_script<'a, F>(s: &mut Script<'a>, name: &str, script: F)
where
    F: AsyncFnOnce(&mut Script<'a>) -> Result<()>,
{
    if let Err(e) = script(s).await {
        println!("{name}: script failed: {e:#}");
        s.put(format!("{name}: error"), format!("{e:#}"));
    }
}

/// The script's reports on a new Paper and on a new Plank, run side by side (the Plank half
/// on its own thread once Paper is up).
fn on_both(script: impl Fn(&Server) -> Report + Sync) -> (Report, Report) {
    side_by_side(
        |started| {
            let world = tempfile::tempdir().unwrap();
            let server = Server::paper(&world.path().join("new")).unwrap();
            started.now();
            server.prepare().unwrap();
            script(&server)
        },
        || {
            let server = Server::plank_new().unwrap();
            server.prepare().unwrap();
            script(&server)
        },
    )
}

// =============================================================================================
// Test 1: window 0
// =============================================================================================

async fn window0(s: &mut Script<'_>) -> Result<()> {
    s.join("Alpha").await?;
    s.put_join("Alpha", "join", Options::default())?;
    s.join("Bravo").await?;
    // Alpha looks straight down, so everything it throws lands at its feet and is picked up
    // again once the pickup delay is over.
    s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
    s.quietly("tp Bravo 3.5 -60 0.5 90 0").await?;
    s.quietly(STONE_FLOOR).await?;
    s.quietly("setblock 2 -60 -2 minecraft:oak_planks").await?;
    s.quietly("setblock -2 -60 -2 minecraft:dirt").await?;

    // ---- Creative ----------------------------------------------------------------------
    s.quietly("gamemode creative Alpha").await?;
    let mut blade = stack("stone", 1)?;
    blade.set(
        plank_items::ComponentType::CUSTOM_NAME,
        plank_items::components::ComponentValue::Text(std::sync::Arc::new(
            plank_items::components::text::Text::literal("Blade"),
        )),
    );
    let mut damaged = stack("diamond_sword", 1)?;
    damaged.set(
        plank_items::ComponentType::DAMAGE,
        plank_items::components::ComponentValue::Int(5),
    );
    for (slot, label, item) in [
        (36, "stone x64", stack("stone", 64)?),
        (37, "oak_log x16", stack("oak_log", 16)?),
        (9, "dirt x32", stack("dirt", 32)?),
        (10, "damaged sword", damaged),
        (11, "leather_helmet", stack("leather_helmet", 1)?),
        (12, "named stone", blade),
        (13, "stone x20", stack("stone", 20)?),
        (14, "shield", stack("shield", 1)?),
        (15, "sword x2 (over the max)", stack("diamond_sword", 2)?),
        (46, "out of range", stack("stone", 1)?),
        (0, "crafting result", stack("stone", 1)?),
    ] {
        step!(s, &format!("creative {slot} {label}"), "Alpha", |p| p
            .creative_slot(slot, &item));
    }
    step!(s, "creative drop dirt", "Alpha", PICKUP_WAIT, |p| p
        .creative_slot(-1, &stack("dirt", 1)?));
    s.quietly("gamemode survival Alpha").await?;
    step!(s, "held 0", "Alpha", |p| p.set_carried_item(0));

    // ---- Survival clicks -----------------------------------------------------------------
    let stone64 = stack("stone", 64)?;
    let stone63 = stack("stone", 63)?;
    step!(s, "pickup 36 predicted", "Alpha", |p| p.click(
        &Click::pickup(0, 36, 0)
            .changed(36, ItemStack::EMPTY)
            .carrying(stone64.clone())
    ));
    step!(s, "place one in 20 predicted", "Alpha", |p| p.click(
        &Click::pickup(0, 20, 1)
            .changed(20, stack("stone", 1)?)
            .carrying(stone63.clone())
    ));
    step!(s, "put back 36 predicted", "Alpha", |p| p.click(
        &Click::pickup(0, 36, 0)
            .changed(36, stone63.clone())
            .carrying(ItemStack::EMPTY)
    ));
    let clicks: &[(&str, i16, i8, ClickType)] = &[
        ("take half of 9", 9, 1, ClickType::Pickup),
        ("place all in 21", 21, 0, ClickType::Pickup),
        (
            "quick move 21 (main to hotbar)",
            21,
            0,
            ClickType::QuickMove,
        ),
        (
            "quick move 38 (hotbar to main)",
            38,
            0,
            ClickType::QuickMove,
        ),
        (
            "quick move 11 (helmet to armor)",
            11,
            0,
            ClickType::QuickMove,
        ),
        ("take helmet from 5", 5, 0, ClickType::Pickup),
        ("put helmet on 5", 5, 0, ClickType::Pickup),
        (
            "quick move 14 (shield to off-hand)",
            14,
            0,
            ClickType::QuickMove,
        ),
        ("quick move 45 (shield back)", 45, 0, ClickType::QuickMove),
        ("swap 20 with hotbar 0", 20, 0, ClickType::Swap),
        ("swap 9 with the off-hand", 9, 40, ClickType::Swap),
        ("swap 45 with hotbar 8", 45, 8, ClickType::Swap),
    ];
    for &(label, slot, button, input) in clicks {
        step!(s, label, "Alpha", |p| p
            .click(&blind(0, slot, button, input)));
    }
    step!(s, "hand swap", "Alpha", |p| p.swap_hands());
    step!(s, "hand swap back", "Alpha", |p| p.swap_hands());
    step!(s, "held 1", "Alpha", |p| p.set_carried_item(1));
    step!(s, "held 0 again", "Alpha", |p| p.set_carried_item(0));
    // Double click: take the stack of 20, collect onto it, put it back.
    for (label, slot, input) in [
        ("take 20", 20, ClickType::Pickup),
        ("double click 20", 20, ClickType::PickupAll),
        ("put back 20", 20, ClickType::Pickup),
    ] {
        step!(s, label, "Alpha", |p| p.click(&blind(0, slot, 0, input)));
    }
    // Throws, picked up again.
    step!(s, "throw one from 20", "Alpha", PICKUP_WAIT, |p| p
        .click(&blind(0, 20, 0, ClickType::Throw)));
    step!(s, "throw all from 20", "Alpha", PICKUP_WAIT, |p| p
        .click(&blind(0, 20, 1, ClickType::Throw)));
    step!(s, "take 13", "Alpha", |p| p.click(&blind(
        0,
        13,
        0,
        ClickType::Pickup
    )));
    step!(s, "drop one outside", "Alpha", PICKUP_WAIT, |p| p
        .click(&blind(0, -999, 1, ClickType::Pickup)));
    step!(s, "drop all outside", "Alpha", PICKUP_WAIT, |p| p
        .click(&blind(0, -999, 0, ClickType::Pickup)));
    // Resyncs and refusals.
    let stale = s.view("Alpha")?.state_id(0) - 1;
    step!(s, "stale state id", "Alpha", |p| p
        .click(&blind(0, 30, 0, ClickType::Pickup).state_id(stale)));
    let held = s.view("Alpha")?.slot(0, 36);
    let mut wrong = held.clone();
    wrong.set_count(held.count() - 1);
    step!(s, "wrong carried prediction", "Alpha", |p| p.click(
        &Click::pickup(0, 36, 0)
            .changed(36, ItemStack::EMPTY)
            .carrying(wrong.clone())
    ));
    step!(s, "put back after the resync", "Alpha", |p| p.click(
        &Click::pickup(0, 36, 0)
            .changed(36, held.clone())
            .carrying(ItemStack::EMPTY)
    ));
    for (label, slot, button, input) in [
        ("slot -5", -5, 0, ClickType::Pickup),
        ("slot 46", 46, 0, ClickType::Pickup),
        ("swap slot -5", -5, 0, ClickType::Swap),
        ("clone in survival", 36, 2, ClickType::Clone),
        ("outside with nothing carried", -999, 0, ClickType::Pickup),
    ] {
        step!(s, label, "Alpha", |p| p
            .click(&blind(0, slot, button, input)));
    }

    // ---- 2x2 grid ------------------------------------------------------------------------
    for (label, slot, button, input) in [
        ("grid: take logs", 37, 0, ClickType::Pickup),
        ("grid: one log into 1", 1, 1, ClickType::Pickup),
        ("grid: logs back", 37, 0, ClickType::Pickup),
        ("grid: take the result", 0, 0, ClickType::Pickup),
        ("grid: planks into 22", 22, 0, ClickType::Pickup),
        ("grid: take logs again", 37, 0, ClickType::Pickup),
        ("grid: a log into 1", 1, 1, ClickType::Pickup),
        ("grid: another log into 1", 1, 1, ClickType::Pickup),
        ("grid: logs back again", 37, 0, ClickType::Pickup),
        ("grid: shift-craft", 0, 0, ClickType::QuickMove),
        ("grid: logs for the close", 37, 0, ClickType::Pickup),
        ("grid: one log left in 2", 2, 1, ClickType::Pickup),
        ("grid: the rest back", 37, 0, ClickType::Pickup),
    ] {
        step!(s, label, "Alpha", |p| p
            .click(&blind(0, slot, button, input)));
    }
    step!(
        s,
        "close the inventory with a log in the grid",
        "Alpha",
        |p| p.close(0)
    );

    // ---- Pick block ----------------------------------------------------------------------
    s.quietly("gamemode creative Alpha").await?;
    step!(s, "creative pick block oak_planks", "Alpha", |p| p
        .pick_block(BlockPos::new(2, FLOOR, -2), false));
    s.quietly("gamemode survival Alpha").await?;
    step!(s, "survival pick block dirt", "Alpha", |p| p
        .pick_block(BlockPos::new(-2, FLOOR, -2), false));

    // ---- Drop key ------------------------------------------------------------------------
    step!(s, "held 0 for the drops", "Alpha", |p| p
        .set_carried_item(0));
    step!(s, "Q drop", "Alpha", PICKUP_WAIT, |p| p.drop_item(false));
    step!(s, "Ctrl+Q drop", "Alpha", PICKUP_WAIT, |p| p
        .drop_item(true));
    // Two drops at the same spot: the item entities merge (M10 D13).
    step!(
        s,
        "two Q drops (merging)",
        "Alpha",
        PICKUP_WAIT,
        |p| async {
            p.drop_item(false).await?;
            p.drop_item(false).await
        }
    );

    // ---- Equipment seen by a player who joins later --------------------------------------
    s.quit("Bravo").await?;
    let marks = s.begin();
    s.join("Bravo").await?;
    let bravo = s.events_of("Bravo", 0, Options::default())?;
    let seen: Vec<&String> = bravo
        .iter()
        .filter(|l| l.starts_with("equipment Alpha"))
        .collect();
    s.put("Bravo rejoins: Alpha's equipment", format!("{seen:?}"));
    s.record("Bravo rejoins", &marks);

    // ---- Hashes of deep components (open item O1) -----------------------------------------
    // Predicted clicks on stacks with components: Paper hashes its stack with vanilla's
    // HashOps and resends the slot when the client's hash differs, so an extra
    // container_set_slot or set_cursor_item on Paper's side means a plank-items hash is wrong
    // (the documented self-healing resend). Bravo sees each stack in Alpha's hand (Paper
    // sanitises container, bundle and crossbow contents for other players).
    hash_clicks(s).await?;

    // A spear's own swing (attack_animation stab) when it is dropped.
    s.quietly("give Alpha minecraft:wooden_spear 1").await?;
    step!(s, "Q drop a spear", "Alpha", PICKUP_WAIT, |p| p
        .drop_item(false));
    // An item sub-predicate in /clear (count 0: only counts).
    s.quietly("give Alpha minecraft:diamond_sword[minecraft:damage=3] 1")
        .await?;
    s.rcon("clear Alpha *[minecraft:damage~{damage:{min:1}}] 0")
        .await?;
    s.quietly("clear Alpha").await?;

    // ---- Kicks ---------------------------------------------------------------------------
    s.join("Charlie").await?;
    s.quietly("tp Charlie 200.5 -60 0.5 0 90").await?;
    remove_far_animals(s).await?;
    // A kick like the 25 drops below: wait for Paper's leave line.
    let marks = s.begin();
    s.session("Charlie")?.set_carried_item(9).await?;
    s.end_when("Charlie: held slot 9", &marks, saw_charlie_leave)
        .await?;
    s.join("Charlie").await?;
    s.quietly("give Charlie minecraft:dirt 64").await?;
    // One socket write, so both servers handle the 25 drops in one tick (separate writes let
    // a tick boundary split them, and the drop limit then does not kick).
    // The kick disconnects Charlie, and a disconnect broadcasts the player-left message to
    // every online player when the server processes it: under load that can land well after
    // the 700 ms quiet window, and Alpha and Bravo receive nothing else in this step, so
    // their quiet starts running at once and their rows close before the line arrives. Wait
    // for the line itself on both observers (and let the usual settle drain what is flushed
    // with it); the row is then compared in full, unchanged.
    let marks = s.begin();
    s.session("Charlie")?.drop_items_at_once(25).await?;
    s.end_when("Charlie: 25 drops at once", &marks, saw_charlie_leave)
        .await?;
    Ok(())
}

/// Whether Alpha and Bravo both got the line that Charlie left since `marks`.
fn saw_charlie_leave(script: &Script<'_>, marks: &Marks) -> bool {
    ["Alpha", "Bravo"].iter().all(|name| {
        let Some(index) = script.players.iter().position(|p| p.name == *name) else {
            return false;
        };
        let Some(mark) = marks[index] else {
            return false;
        };
        script
            .events_of(name, mark, Options::default())
            .is_ok_and(|lines| {
                lines
                    .iter()
                    .any(|line| line.contains("multiplayer.player.left[Charlie]"))
            })
    })
}

/// How long the animal removal waits for chunk entities to load and for deaths to end (a
/// killed mob is removed 20 ticks after its death event, longer than a settle's quiet period).
const ANIMALS_WAIT: Duration = Duration::from_millis(1500);

/// Paper's flat world generates animals with every new chunk, and [`Server::prepare`] removed
/// only those around the spawn: the chunks Charlie loads far away bring their own, whose
/// grazing (a grass block turned into dirt once, in the W2 gate), eating animations, eggs and
/// sounds would land in Charlie's rows at random. Paper only (Plank has no mobs): they are
/// killed once the chunks' entities have loaded, again for any that loaded later, and the
/// deaths are waited out so their packets stay out of the next row.
async fn remove_far_animals(s: &mut Script<'_>) -> Result<()> {
    if s.kind() != Kind::Paper {
        return Ok(());
    }
    for _ in 0..2 {
        s.wait(ANIMALS_WAIT).await?;
        let answer = s
            .quietly("kill @e[type=!minecraft:player,type=!minecraft:item]")
            .await?;
        println!("far animals: {}", answer.trim());
    }
    s.wait(ANIMALS_WAIT).await
}

/// Stacks with deep components, given with `/give` on both servers.
const HASHED: &[(&str, &str)] = &[
    (
        "potion_contents",
        r#"minecraft:potion[minecraft:potion_contents={potion:"minecraft:swiftness"}]"#,
    ),
    (
        "potion_contents custom",
        r#"minecraft:potion[minecraft:potion_contents={custom_color:255,custom_effects:[{id:"minecraft:speed",amplifier:1b,duration:200}]}]"#,
    ),
    (
        "attribute_modifiers",
        r#"minecraft:stone[minecraft:attribute_modifiers=[{type:"minecraft:attack_damage",amount:2.0,operation:"add_value",id:"plank:test",slot:"mainhand"}]]"#,
    ),
    (
        "written_book_content",
        r#"minecraft:written_book[minecraft:written_book_content={title:"T",author:"A",pages:["p"]}]"#,
    ),
    (
        "writable_book_content",
        r#"minecraft:writable_book[minecraft:writable_book_content={pages:["one","two"]}]"#,
    ),
    (
        "tool",
        "minecraft:stick[minecraft:tool={rules:[],default_mining_speed:2.0,damage_per_block:1}]",
    ),
    (
        "fireworks",
        r#"minecraft:firework_rocket[minecraft:fireworks={flight_duration:2,explosions:[{shape:"star",colors:[16711680]}]}]"#,
    ),
    (
        "container",
        r#"minecraft:shulker_box[minecraft:container=[{slot:0,item:{id:"minecraft:stone",count:2}}]]"#,
    ),
    (
        "bundle_contents",
        r#"minecraft:bundle[minecraft:bundle_contents=[{id:"minecraft:dirt",count:3}]]"#,
    ),
    (
        "charged_projectiles",
        r#"minecraft:crossbow[minecraft:charged_projectiles=[{id:"minecraft:arrow"}]]"#,
    ),
    (
        "banner_patterns",
        r#"minecraft:white_banner[minecraft:banner_patterns=[{pattern:"minecraft:stripe_top",color:"red"}]]"#,
    ),
    (
        "trim",
        r#"minecraft:leather_chestplate[minecraft:trim={material:"minecraft:gold",pattern:"minecraft:coast"}]"#,
    ),
    (
        "profile",
        r#"minecraft:player_head[minecraft:profile={name:"Alpha"}]"#,
    ),
    (
        "can_break",
        r#"minecraft:wooden_pickaxe[minecraft:can_break={blocks:"minecraft:stone"}]"#,
    ),
    (
        "lore styled",
        r#"minecraft:stone[minecraft:lore=[{text:"x",color:"blue",italic:false},"y"]]"#,
    ),
];

/// For each [`HASHED`] stack: `/give` it to an empty inventory (hotbar 0, the selected
/// slot), pick it up and put it back with the predicted stacks (their `plank-items` hashes).
async fn hash_clicks(s: &mut Script<'_>) -> Result<()> {
    s.session("Alpha")?.set_carried_item(0).await?;
    for (label, spec) in HASHED {
        s.quietly("clear Alpha").await?;
        let answer = s.quietly(&format!("give Alpha {spec} 1")).await?;
        let view = s.view("Alpha")?;
        let stack = view.slot(0, 36);
        let shown = if stack.is_empty() {
            format!("nothing readable ({answer:?}, {:?})", view.skipped.last())
        } else {
            plank_testkit::inventory_cases::stack_text(&stack)
        };
        s.put(format!("hash {label}: stack"), shown);
        if stack.is_empty() || plank_testkit::stacks::hashed(&stack).is_err() {
            continue;
        }
        step!(s, &format!("hash {label}: pick up"), "Alpha", |p| p.click(
            &Click::pickup(0, 36, 0)
                .changed(36, ItemStack::EMPTY)
                .carrying(stack.clone())
        ));
        step!(s, &format!("hash {label}: put back"), "Alpha", |p| p.click(
            &Click::pickup(0, 36, 0)
                .changed(36, stack.clone())
                .carrying(ItemStack::EMPTY)
        ));
    }
    s.quietly("clear Alpha").await?;
    Ok(())
}

async fn window0_report(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha", "Bravo", "Charlie"], Options::default()).unwrap();
    run_script(&mut s, "window 0", async |s| window0(s).await).await;
    s.finish().await.unwrap()
}

// =============================================================================================
// Test: the screens of mounts
// =============================================================================================

/// The network id of the last entity of type `name` that `who` saw spawn.
fn last_spawned(s: &mut Script<'_>, who: &str, name: &str) -> Result<i32> {
    // The client translates what it reads to the canonical ids.
    let entity_types = plank_data::registry::static_registry_for(
        plank_data::translation::canonical_version(),
        "minecraft:entity_type",
    )
    .context("the entity types")?;
    let trace = s.session(who)?.trace();
    trace
        .packets
        .iter()
        .rev()
        .filter(|p| p.state == State::Play && p.id == cb::ADD_ENTITY)
        .filter_map(|p| decode_exact::<AddEntity>(&p.body).ok())
        .find(|add| {
            u32::try_from(add.entity_type.0)
                .ok()
                .and_then(|id| entity_types.entry(id))
                == Some(name)
        })
        .map(|add| add.entity_id.0)
        .with_context(|| format!("{who} saw no {name} spawn"))
}

/// The window of the last `mount_screen_open` that `who` received.
fn mount_window(s: &mut Script<'_>, who: &str) -> Result<i32> {
    let trace = s.session(who)?.trace();
    trace
        .packets
        .iter()
        .rev()
        .find(|p| p.state == State::Play && p.id == cb::MOUNT_SCREEN_OPEN)
        .map(|p| decode_exact::<MountScreenOpen>(&p.body))
        .transpose()?
        .map(|open| open.container_id.0)
        .with_context(|| format!("{who} got no mount screen"))
}

/// A sneaking use of a tame horse and of a tame nautilus opens their inventory screens (the
/// mount screen packet, the menu's contents); closing them again.
async fn mount_screens(s: &mut Script<'_>) -> Result<()> {
    s.join("Alpha").await?;
    s.quietly("gamemode creative Alpha").await?;
    s.quietly("clear Alpha").await?;
    s.quietly("tp Alpha 0.5 -60 0.5 0 0").await?;
    let owner = crate::differential_mobs::uuid_ints(offline_uuid("Alpha"));
    let still = "NoAI:1b,Silent:1b,PersistenceRequired:1b";
    // The game runs: nothing that is printed may follow the wall clock.
    // A nautilus out of water loses one air every tick, NoAI or not: its cell is a walled
    // water column. A horse on grass may start grazing by a random draw: it stands on stone.
    for command in [
        "fill -1 -60 1 1 -59 3 minecraft:glass",
        "fill 0 -60 2 0 -59 2 minecraft:water",
        "fill 1 -61 -1 3 -61 1 minecraft:stone",
    ] {
        s.quietly(command).await?;
    }
    for (kind, at, extra) in [
        ("horse", "2.5 -60 0.5", "Tame:1b,Variant:0".to_owned()),
        ("nautilus", "0.5 -60 2.5", format!("Owner:{owner}")),
    ] {
        s.quietly(&format!("summon minecraft:{kind} {at} {{{still},{extra}}}"))
            .await?;
        let entity = last_spawned(s, "Alpha", &format!("minecraft:{kind}"))?;
        step!(s, &format!("open the {kind}'s inventory"), "Alpha", |p| p
            .send(&Interact {
                entity_id: VarInt(entity),
                hand: InteractionHand::MainHand,
                location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
                using_secondary_action: true,
            }));
        let window = mount_window(s, "Alpha")?;
        step!(s, &format!("close the {kind}'s inventory"), "Alpha", |p| p
            .close(window));
        s.quietly(&format!("kill @e[type=minecraft:{kind}]"))
            .await?;
        // Its 20 ticks of dying end before the next step.
        s.wait_server_ticks(25).await?;
        s.settle().await?;
    }
    Ok(())
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn mount_screens_differential() {
    log_to_stdout();
    let (paper, plank) = on_both(|server| {
        runtime().block_on(async {
            let mut s = container_script(server, &["Alpha"]);
            run_script(&mut s, "mount screens", async |s| mount_screens(s).await).await;
            s.finish().await.unwrap()
        })
    });
    assert_rows("mount_screens_differential", &rows(&paper, &plank), &[]);
}

/// A spear dropped and picked up again.
const WHY_SPEAR_SEEN: &str = "sometimes equal: where the attack-speed update_attributes of \
    the emptied and refilled hand falls among the item entity's packets depends on the tick the \
    tracker runs on, so both sides are pinned by content";

/// Paper and Plank differences of [`inventory_differential`].
const KNOWN_ITEMS: &[Known] = &[
    Known {
        label: "Q drop a spear @Alpha",
        paper: Expect::Has("attributes Alpha 5=4 [minecraft:base_attack_speed"),
        plank: Expect::Has("attributes Alpha 5=4 [minecraft:base_attack_speed"),
        why: WHY_SPEAR_SEEN,
    },
    Known {
        label: "Q drop a spear @Bravo",
        paper: Expect::Has("attributes Alpha 5=4 [minecraft:base_attack_speed"),
        plank: Expect::Has(
            "take E1 by Alpha amount 1 | remove [E1] | equipment Alpha [0=1 wooden_spear]",
        ),
        why: WHY_SPEAR_SEEN,
    },
];

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn inventory_differential() {
    log_to_stdout();
    let (paper, plank) = on_both(|server| runtime().block_on(window0_report(server)));
    let mut all = rows(&paper, &plank);
    for row in all
        .iter_mut()
        .filter(|row| row.label.starts_with("two Q drops (merging) @"))
    {
        row.paper = canonical_merge(&row.paper);
        row.plank = canonical_merge(&row.plank);
    }
    assert_rows("inventory_differential", &all, KNOWN_ITEMS);
}

/// Two equal item entities merge into whichever one's 2-tick merge check fires first, which
/// depends on the tick-count parity at the drop and on when the packets arrive, on Paper and
/// on Plank alike. The merging rows are made survivor-agnostic: when the first drop (`E1`) is
/// the one removed and the second (`E2`) takes the count, the two names are swapped from the
/// removal on, so the row reads as if `E1` had survived. Everything else (the counts, the
/// take, the order of the packets) is still compared.
fn canonical_merge(row: &str) -> String {
    let parts: Vec<&str> = row.split(" | ").collect();
    let Some(at) = parts
        .windows(2)
        .position(|pair| pair[0] == "remove [E1]" && pair[1].starts_with("entity_data E2 [8="))
    else {
        return row.to_owned();
    };
    let swapped: Vec<String> = parts[at..].iter().map(|part| swap_e1_e2(part)).collect();
    parts[..at]
        .iter()
        .map(|part| (*part).to_owned())
        .chain(swapped)
        .collect::<Vec<_>>()
        .join(" | ")
}

/// `part` with the entity names `E1` and `E2` exchanged (whole names only: `E12` stays).
fn swap_e1_e2(part: &str) -> String {
    let chars: Vec<char> = part.chars().collect();
    let mut out = String::with_capacity(part.len());
    let mut i = 0;
    while i < chars.len() {
        let starts_name = chars[i] == 'E'
            && (i == 0 || !chars[i - 1].is_ascii_alphanumeric())
            && matches!(chars.get(i + 1), Some('1' | '2'))
            && !chars.get(i + 2).is_some_and(char::is_ascii_digit);
        if starts_name {
            out.push('E');
            out.push(if chars[i + 1] == '1' { '2' } else { '1' });
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[test]
fn merging_rows_are_survivor_agnostic() {
    let paper = "add_entity E1 type 72 | entity_data E1 [8=1 stone] | add_entity E2 type 72 |                  entity_data E2 [8=1 stone] | remove [E2] | entity_data E1 [8=2 stone] |                  take E1 by Alpha amount 2 | remove [E1]";
    let plank = "add_entity E1 type 72 | entity_data E1 [8=1 stone] | add_entity E2 type 72 |                  entity_data E2 [8=1 stone] | remove [E1] | entity_data E2 [8=2 stone] |                  take E2 by Alpha amount 2 | remove [E2]";
    assert_eq!(canonical_merge(paper), paper);
    assert_eq!(canonical_merge(plank), paper);
    // A different count after the merge is still a difference.
    let wrong = plank.replace("[8=2 stone]", "[8=3 stone]");
    assert_ne!(canonical_merge(&wrong), paper);
}

// =============================================================================================
// Test 2: containers and the saved-state cross-load
// =============================================================================================

/// Single chest A (facing north).
const CHEST: BlockPos = BlockPos::new(2, FLOOR, 3);
/// Double chest: right half (slots 0-26) and left half.
const DOUBLE_RIGHT: BlockPos = BlockPos::new(-1, FLOOR, 3);
const DOUBLE_LEFT: BlockPos = BlockPos::new(-2, FLOOR, 3);
const BARREL: BlockPos = BlockPos::new(4, FLOOR, 3);
const TRAPPED: BlockPos = BlockPos::new(1, FLOOR, 3);
const ENDER: BlockPos = BlockPos::new(-3, FLOOR, 3);
const SHULKER: BlockPos = BlockPos::new(-3, FLOOR, -3);
const DISPENSER: BlockPos = BlockPos::new(-1, FLOOR, -3);
const DROPPER: BlockPos = BlockPos::new(1, FLOOR, -3);
const HOPPER: BlockPos = BlockPos::new(3, FLOOR, -3);
const LOCKED: BlockPos = BlockPos::new(-3, FLOOR, 1);
const LOOT: BlockPos = BlockPos::new(3, FLOOR, -1);
/// Seeded loot tables in other containers: a chest (ancient city: enchanted gear), a barrel,
/// a shulker box (shipwreck treasure), a dispenser (trial chamber) and a hopper (pillager
/// outpost: more stacks than its five slots).
const LOOT_CHEST: BlockPos = BlockPos::new(0, FLOOR, 4);
const LOOT_BARREL: BlockPos = BlockPos::new(-1, FLOOR, 4);
const LOOT_SHULKER: BlockPos = BlockPos::new(1, FLOOR, 4);
const LOOT_DISPENSER: BlockPos = BlockPos::new(-2, FLOOR, 4);
const LOOT_HOPPER: BlockPos = BlockPos::new(2, FLOOR, 4);
const FURNACE: BlockPos = BlockPos::new(-3, FLOOR, -1);
/// Workstations M7 does not open (D22 should-tier, not implemented).
const STONECUTTER: BlockPos = BlockPos::new(-4, FLOOR, 0);
const SMITHING: BlockPos = BlockPos::new(4, FLOOR, 0);
const LOOM: BlockPos = BlockPos::new(-4, FLOOR, -2);
const BLOCKED: BlockPos = BlockPos::new(5, FLOOR, -1);
const VICTIM: BlockPos = BlockPos::new(0, FLOOR, 2);
/// Cross-load: chest X (decodable items), chest Y (a locked stack) and an ender chest.
const CHEST_X: BlockPos = BlockPos::new(0, FLOOR, -2);
const CHEST_Y: BlockPos = BlockPos::new(-2, FLOOR, -2);
const ENDER_X: BlockPos = BlockPos::new(2, FLOOR, -2);

/// The container blocks, placed with `/setblock` on both servers.
const CONTAINERS: &[&str] = &[
    r#"setblock 2 -60 3 minecraft:chest[facing=north]{Items:[{Slot:0b,id:"minecraft:oak_log",count:7},{Slot:13b,id:"minecraft:diamond_sword",count:1,components:{"minecraft:damage":3}},{Slot:20b,id:"minecraft:bundle",count:1,components:{"minecraft:bundle_contents":[{id:"minecraft:dirt",count:10},{id:"minecraft:stone",count:5}]}}]}"#,
    r#"setblock -1 -60 3 minecraft:chest[facing=north,type=right]{Items:[{Slot:0b,id:"minecraft:stone",count:10}]}"#,
    r#"setblock -2 -60 3 minecraft:chest[facing=north,type=left]{Items:[{Slot:0b,id:"minecraft:dirt",count:5}]}"#,
    r#"setblock 4 -60 3 minecraft:barrel[facing=up]{Items:[{Slot:4b,id:"minecraft:oak_planks",count:12}]}"#,
    "setblock 1 -60 3 minecraft:trapped_chest[facing=north]",
    "setblock -3 -60 3 minecraft:ender_chest[facing=north]",
    r#"setblock -3 -60 -3 minecraft:shulker_box{Items:[{Slot:0b,id:"minecraft:stone",count:3}]}"#,
    r#"setblock -1 -60 -3 minecraft:dispenser[facing=up]{Items:[{Slot:4b,id:"minecraft:arrow",count:16}]}"#,
    r#"setblock 1 -60 -3 minecraft:dropper[facing=up]{Items:[{Slot:0b,id:"minecraft:dirt",count:2}]}"#,
    r#"setblock 3 -60 -3 minecraft:hopper{Items:[{Slot:2b,id:"minecraft:stone",count:1}]}"#,
    r#"setblock -3 -60 1 minecraft:chest[facing=east]{lock:{items:"minecraft:diamond"}}"#,
    r#"setblock 3 -60 -1 minecraft:chest[facing=west]{LootTable:"minecraft:chests/simple_dungeon",LootTableSeed:42L}"#,
    r#"setblock 0 -60 4 minecraft:chest[facing=north]{LootTable:"minecraft:chests/ancient_city",LootTableSeed:9L}"#,
    r#"setblock -1 -60 4 minecraft:barrel[facing=up]{LootTable:"minecraft:barrels/abandoned_camp_barrel",LootTableSeed:7L}"#,
    r#"setblock 1 -60 4 minecraft:shulker_box{LootTable:"minecraft:chests/shipwreck_treasure",LootTableSeed:5L}"#,
    r#"setblock -2 -60 4 minecraft:dispenser[facing=up]{LootTable:"minecraft:dispensers/trial_chambers/chamber",LootTableSeed:3L}"#,
    r#"setblock 2 -60 4 minecraft:hopper{LootTable:"minecraft:chests/pillager_outpost",LootTableSeed:11L}"#,
    "setblock -3 -60 -1 minecraft:furnace[facing=east]",
    "setblock -4 -60 0 minecraft:stonecutter[facing=east]",
    "setblock 4 -60 0 minecraft:smithing_table",
    "setblock -4 -60 -2 minecraft:loom[facing=east]",
    "setblock 5 -60 -1 minecraft:chest[facing=west]",
    "setblock 5 -59 -1 minecraft:stone",
    r#"setblock 0 -60 2 minecraft:chest[facing=north]{Items:[{Slot:0b,id:"minecraft:stone",count:1}]}"#,
];

/// Uses the top face of `at` with the main hand (opens a container).
async fn open(s: &mut Script<'_>, label: &str, who: &str, at: BlockPos) -> Result<()> {
    step!(s, label, who, |p| p.use_item_on(
        InteractionHand::MainHand,
        at,
        direction::UP,
        [0.5, 1.0, 0.5]
    ));
    Ok(())
}

/// Closes the menu `who` has open (a recorded step).
async fn close(s: &mut Script<'_>, label: &str, who: &str) -> Result<()> {
    // Without an open menu (one that did not open), the step only records what arrives.
    let window = s.view(who)?.open;
    step!(s, label, who, |p| async {
        match window {
            Some(window) => p.close(window).await,
            None => Ok(()),
        }
    });
    Ok(())
}

/// Closes whatever `who` has open, recording nothing.
async fn close_quietly(s: &mut Script<'_>, who: &str) -> Result<()> {
    if let Some(window) = s.view(who)?.open {
        s.session(who)?.close(window).await?;
        s.handled(who).await?;
    }
    s.settle().await
}

/// A blind click in the menu `who` has open, recorded once the server has handled it.
async fn click(
    s: &mut Script<'_>,
    label: &str,
    who: &str,
    slot: i16,
    button: i8,
    input: ClickType,
) -> Result<()> {
    // Without an open menu the click goes to window 0, like a client with its inventory.
    let window = s.view(who)?.open.unwrap_or(0);
    let marks = s.begin();
    s.session(who)?
        .click(&blind(window, slot, button, input))
        .await?;
    s.handled(who).await?;
    s.end(label, &marks).await
}

/// The count of `item` in menu slots `slots` of the menu `who` has open, as `who` sees it.
/// Per-server on purpose: a step that changes nothing on this server fails here instead of
/// comparing two empty rows.
fn menu_item_count(s: &mut Script<'_>, who: &str, slots: &[usize], item: &str) -> Result<i32> {
    let view = s.view(who)?;
    let window = view
        .open
        .with_context(|| format!("{who} has no menu open"))?;
    Ok(slots
        .iter()
        .map(|&slot| {
            let stack = view.slot(window, slot);
            if stack.item().name() == item {
                stack.count()
            } else {
                0
            }
        })
        .sum())
}

/// The count of `item` on `who`'s cursor, as `who` sees it.
fn carried_item_count(s: &mut Script<'_>, who: &str, item: &str) -> Result<i32> {
    let view = s.view(who)?;
    Ok(if view.carried.item().name() == item {
        view.carried.count()
    } else {
        0
    })
}

/// The number a `data get ... .count` answer carries: after `has the following ... data:` a
/// plain, suffixed or bracketed count. No match at all counts as 0; several matches are an
/// error here, because summing them needs the slots one by one.
fn counted(answer: &str) -> Result<i32> {
    anyhow::ensure!(
        !answer.to_ascii_lowercase().contains("multiple"),
        "a data get matched several stacks: {answer:?}"
    );
    if !answer.contains("has the following") {
        return Ok(0);
    }
    let tail = answer.rsplit(": ").next().unwrap_or_default().trim();
    let inner = tail.trim().trim_start_matches('[').trim_end_matches(']');
    let mut total = 0;
    for part in inner.split(',') {
        let part = part
            .trim()
            .trim_end_matches(|c: char| c.is_ascii_alphabetic());
        if part.is_empty() {
            continue;
        }
        total += part.parse::<i32>()?;
    }
    Ok(total)
}

/// [`counted`] of a console command's answer.
fn command_count(s: &mut Script<'_>, command: &str) -> Result<i32> {
    let answer = s.command(command)?;
    counted(&answer).with_context(|| format!("`{command}` answered {answer:?}"))
}

async fn containers(s: &mut Script<'_>) -> Result<()> {
    s.join("Alpha").await?;
    s.join("Bravo").await?;
    s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
    s.quietly("tp Bravo 3.5 -60 0.5 90 0").await?;
    s.quietly(STONE_FLOOR).await?;
    for command in CONTAINERS {
        s.quietly(command).await?;
    }
    // Hotbar 0..: stone, oak logs, a shulker box; the selected slot (8) stays empty.
    s.session("Alpha")?.set_carried_item(8).await?;
    for give in [
        "give Alpha minecraft:stone 32",
        "give Alpha minecraft:oak_log 5",
        "give Alpha minecraft:shulker_box 1",
    ] {
        s.quietly(give).await?;
    }

    // ---- Single chest --------------------------------------------------------------------
    open(s, "open chest", "Alpha", CHEST).await?;
    click(
        s,
        "chest: quick move 0 (to the player)",
        "Alpha",
        0,
        0,
        ClickType::QuickMove,
    )
    .await?;
    click(
        s,
        "chest: quick move 54 (stone to the chest)",
        "Alpha",
        54,
        0,
        ClickType::QuickMove,
    )
    .await?;
    click(
        s,
        "chest: take the sword",
        "Alpha",
        13,
        0,
        ClickType::Pickup,
    )
    .await?;
    click(s, "chest: sword into 14", "Alpha", 14, 0, ClickType::Pickup).await?;
    click(
        s,
        "chest: swap 14 with hotbar 0",
        "Alpha",
        14,
        0,
        ClickType::Swap,
    )
    .await?;
    click(
        s,
        "chest: swap 0 with the off-hand",
        "Alpha",
        0,
        40,
        ClickType::Swap,
    )
    .await?;
    // A bundle (dirt 10, stone 5) in slot 20: selecting its second entry, taking it out and
    // inserting it again (the client scrolls, then clicks).
    step!(s, "chest: bundle select 1", "Alpha", |p| p
        .select_bundle_item(20, 1));
    click(
        s,
        "chest: bundle take the selected entry",
        "Alpha",
        20,
        1,
        ClickType::Pickup,
    )
    .await?;
    click(
        s,
        "chest: bundle insert it back",
        "Alpha",
        20,
        0,
        ClickType::Pickup,
    )
    .await?;
    click(
        s,
        "chest: bundle take the first entry",
        "Alpha",
        20,
        1,
        ClickType::Pickup,
    )
    .await?;
    click(
        s,
        "chest: bundle put it into 21",
        "Alpha",
        21,
        0,
        ClickType::Pickup,
    )
    .await?;
    let window = s.open_menu("Alpha")?;
    step!(s, "chest: throw one log", "Alpha", PICKUP_WAIT, |p| p
        .click(&blind(window, 55, 0, ClickType::Throw)));
    click(
        s,
        "chest: right click half of 55",
        "Alpha",
        55,
        1,
        ClickType::Pickup,
    )
    .await?;
    click(
        s,
        "chest: double click 56",
        "Alpha",
        56,
        0,
        ClickType::PickupAll,
    )
    .await?;
    click(s, "chest: back into 55", "Alpha", 55, 0, ClickType::Pickup).await?;
    close(s, "close chest", "Alpha").await?;

    // ---- Open while open (S4) ------------------------------------------------------------
    open(s, "reopen chest", "Alpha", CHEST).await?;
    // The chest's 5-tick viewer recheck closes it at a different point of the tick on each
    // server: compared as sets.
    let marks = s.begin();
    let before = s.sequence("Alpha")?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BARREL,
            direction::UP,
            [0.5, 1.0, 0.5],
        )
        .await?;
    s.handled_since("Alpha", before).await?;
    s.end_unordered("open barrel over the chest (any order)", &marks)
        .await?;
    click(
        s,
        "barrel: quick move 4",
        "Alpha",
        4,
        0,
        ClickType::QuickMove,
    )
    .await?;
    close(s, "close barrel", "Alpha").await?;

    // ---- Double chest --------------------------------------------------------------------
    open(s, "open double chest", "Alpha", DOUBLE_LEFT).await?;
    click(
        s,
        "double: quick move 27 (left half)",
        "Alpha",
        27,
        0,
        ClickType::QuickMove,
    )
    .await?;
    click(
        s,
        "double: quick move 0 (right half)",
        "Alpha",
        0,
        0,
        ClickType::QuickMove,
    )
    .await?;
    close(s, "close double chest", "Alpha").await?;
    open(
        s,
        "open double chest from the right half",
        "Alpha",
        DOUBLE_RIGHT,
    )
    .await?;
    close(s, "close double chest again", "Alpha").await?;

    // ---- Shulker box: no shulker boxes inside --------------------------------------------
    open(s, "open shulker box", "Alpha", SHULKER).await?;
    // Player hotbar 2 (the shulker box item) is menu slot 56 in a 3-row menu.
    click(
        s,
        "shulker: take the shulker box item",
        "Alpha",
        56,
        0,
        ClickType::Pickup,
    )
    .await?;
    anyhow::ensure!(
        !s.view("Alpha")?.carried.is_empty(),
        "shulker: the shulker box item is not on the cursor"
    );
    click(
        s,
        "shulker: try to put it in 1",
        "Alpha",
        1,
        0,
        ClickType::Pickup,
    )
    .await?;
    anyhow::ensure!(
        !s.view("Alpha")?.carried.is_empty(),
        "shulker: the box left the cursor, so it went into the shulker box"
    );
    click(s, "shulker: put it back", "Alpha", 56, 0, ClickType::Pickup).await?;
    click(
        s,
        "shulker: quick move the shulker box item",
        "Alpha",
        56,
        0,
        ClickType::QuickMove,
    )
    .await?;
    click(
        s,
        "shulker: quick move 0",
        "Alpha",
        0,
        0,
        ClickType::QuickMove,
    )
    .await?;
    close(s, "close shulker box", "Alpha").await?;

    // ---- 3x3 and hopper ------------------------------------------------------------------
    // Menu slot 9 of the dispenser (container slots 0-8, then the main inventory, then the
    // hotbar) is the first main-inventory slot: slot source `inventory.0` (inventory index
    // 9). Put a known stack there before opening, or "quick move 9 back" shift-clicks an
    // empty slot and proves nothing.
    s.quietly("item replace entity Alpha inventory.0 with minecraft:snowball 7")
        .await?;
    open(s, "open dispenser", "Alpha", DISPENSER).await?;
    click(
        s,
        "dispenser: quick move 4",
        "Alpha",
        4,
        0,
        ClickType::QuickMove,
    )
    .await?;
    click(
        s,
        "dispenser: quick move 9 back",
        "Alpha",
        9,
        0,
        ClickType::QuickMove,
    )
    .await?;
    let in_dispenser = menu_item_count(
        s,
        "Alpha",
        &[0, 1, 2, 3, 4, 5, 6, 7, 8],
        "minecraft:snowball",
    )?;
    let back_slot_empty = s.view("Alpha")?.slot(s.open_menu("Alpha")?, 9).is_empty();
    anyhow::ensure!(
        in_dispenser == 7 && back_slot_empty,
        "dispenser: quick move 9 back moved nothing (snowballs in the dispenser: \
         {in_dispenser}, menu slot 9 empty: {back_slot_empty})"
    );
    close(s, "close dispenser", "Alpha").await?;
    open(s, "open dropper", "Alpha", DROPPER).await?;
    close(s, "close dropper", "Alpha").await?;
    // Menu slot 5 of the hopper (container slots 0-4, then the main inventory) is the same
    // first main-inventory slot (`inventory.0`): give it a known stack before opening, for
    // the same reason.
    s.quietly("item replace entity Alpha inventory.0 with minecraft:gravel 4")
        .await?;
    open(s, "open hopper", "Alpha", HOPPER).await?;
    click(s, "hopper: take 2", "Alpha", 2, 0, ClickType::Pickup).await?;
    click(s, "hopper: put into 0", "Alpha", 0, 0, ClickType::Pickup).await?;
    click(
        s,
        "hopper: quick move 5 (player)",
        "Alpha",
        5,
        0,
        ClickType::QuickMove,
    )
    .await?;
    let in_hopper = menu_item_count(s, "Alpha", &[0, 1, 2, 3, 4], "minecraft:gravel")?;
    let player_slot_empty = s.view("Alpha")?.slot(s.open_menu("Alpha")?, 5).is_empty();
    anyhow::ensure!(
        in_hopper == 4 && player_slot_empty,
        "hopper: quick move 5 (player) moved nothing (gravel in the hopper: {in_hopper}, \
         menu slot 5 empty: {player_slot_empty})"
    );
    close(s, "close hopper", "Alpha").await?;
    open(s, "open trapped chest", "Alpha", TRAPPED).await?;
    close(s, "close trapped chest", "Alpha").await?;

    // ---- Ender chest: each player's own items --------------------------------------------
    open(s, "open ender chest", "Alpha", ENDER).await?;
    click(
        s,
        "ender: quick move 54 in",
        "Alpha",
        54,
        0,
        ClickType::QuickMove,
    )
    .await?;
    close(s, "close ender chest", "Alpha").await?;
    s.quietly("tp Bravo -1.5 -60 1.5 90 0").await?;
    open(s, "Bravo opens the ender chest", "Bravo", ENDER).await?;
    close(s, "Bravo closes the ender chest", "Bravo").await?;
    s.quietly("tp Bravo 3.5 -60 0.5 90 0").await?;

    // ---- Two viewers -----------------------------------------------------------------------
    // Slot 0 held nothing at this phase, so Bravo's two clicks showed nothing on either
    // server. Give the chest a known stack first (emerald occurs nowhere else in this
    // script, so the count at the end is over this stack alone), then let both viewers take
    // from the same slot while the other still looks: Alpha right-clicks half of it, Bravo
    // right-clicks the same slot, Bravo left-clicks what is left into 1, and Alpha puts his
    // half back. What both players see after each click is the row compared.
    let emerald = "minecraft:emerald";
    s.quietly(&format!(
        "item replace block {} {} {} container.0 with minecraft:emerald 12",
        CHEST.x, CHEST.y, CHEST.z
    ))
    .await?;
    s.handled("Alpha").await?;
    s.settle().await?;
    open(s, "two viewers: Alpha opens", "Alpha", CHEST).await?;
    open(s, "two viewers: Bravo opens", "Bravo", CHEST).await?;
    click(
        s,
        "two viewers: Alpha takes half of 0",
        "Alpha",
        0,
        1,
        ClickType::Pickup,
    )
    .await?;
    let alpha_carried = carried_item_count(s, "Alpha", emerald)?;
    let bravo_carried = carried_item_count(s, "Bravo", emerald)?;
    let alpha_slot0 = menu_item_count(s, "Alpha", &[0], emerald)?;
    let bravo_slot0 = menu_item_count(s, "Bravo", &[0], emerald)?;
    anyhow::ensure!(
        alpha_carried == 6 && bravo_carried == 0 && alpha_slot0 == 6 && bravo_slot0 == 6,
        "two viewers: Alpha taking half of 0 left Alpha's cursor {alpha_carried}, Bravo's \
         {bravo_carried}, and slot 0 at {alpha_slot0} for Alpha and {bravo_slot0} for Bravo \
         (expected 6, 0, 6, 6)"
    );
    click(
        s,
        "two viewers: Bravo takes half of 0",
        "Bravo",
        0,
        1,
        ClickType::Pickup,
    )
    .await?;
    let alpha_carried = carried_item_count(s, "Alpha", emerald)?;
    let bravo_carried = carried_item_count(s, "Bravo", emerald)?;
    let alpha_slot0 = menu_item_count(s, "Alpha", &[0], emerald)?;
    let bravo_slot0 = menu_item_count(s, "Bravo", &[0], emerald)?;
    anyhow::ensure!(
        alpha_carried == 6 && bravo_carried == 3 && alpha_slot0 == 3 && bravo_slot0 == 3,
        "two viewers: Bravo taking half of 0 left Alpha's cursor {alpha_carried}, Bravo's \
         {bravo_carried}, and slot 0 at {alpha_slot0} for Alpha and {bravo_slot0} for Bravo \
         (expected 6, 3, 3, 3)"
    );
    click(
        s,
        "two viewers: Bravo takes 0",
        "Bravo",
        0,
        0,
        ClickType::Pickup,
    )
    .await?;
    let alpha_carried = carried_item_count(s, "Alpha", emerald)?;
    let bravo_carried = carried_item_count(s, "Bravo", emerald)?;
    let alpha_slot0 = menu_item_count(s, "Alpha", &[0], emerald)?;
    let bravo_slot0 = menu_item_count(s, "Bravo", &[0], emerald)?;
    anyhow::ensure!(
        alpha_carried == 6 && bravo_carried == 6 && alpha_slot0 == 0 && bravo_slot0 == 0,
        "two viewers: Bravo taking 0 left Alpha's cursor {alpha_carried}, Bravo's \
         {bravo_carried}, and slot 0 at {alpha_slot0} for Alpha and {bravo_slot0} for Bravo \
         (expected 6, 6, 0, 0)"
    );
    click(
        s,
        "two viewers: Bravo puts it in 1",
        "Bravo",
        1,
        0,
        ClickType::Pickup,
    )
    .await?;
    let alpha_carried = carried_item_count(s, "Alpha", emerald)?;
    let bravo_carried = carried_item_count(s, "Bravo", emerald)?;
    let alpha_slot1 = menu_item_count(s, "Alpha", &[1], emerald)?;
    let bravo_slot1 = menu_item_count(s, "Bravo", &[1], emerald)?;
    anyhow::ensure!(
        alpha_carried == 6 && bravo_carried == 0 && alpha_slot1 == 6 && bravo_slot1 == 6,
        "two viewers: Bravo putting it in 1 left Alpha's cursor {alpha_carried}, Bravo's \
         {bravo_carried}, and slot 1 at {alpha_slot1} for Alpha and {bravo_slot1} for Bravo \
         (expected 6, 0, 6, 6)"
    );
    // Count the emeralds the chest, both cursors and both inventories hold now, by console
    // commands for the chest (the two slots it can be in) and the inventories, and require
    // the total to be the 12 given: nothing doubled between the viewers, nothing lost. The
    // cursors are counted as each player sees them: a carried stack is in no entity NBT for
    // a command to read.
    let chest_emerald = command_count(
        s,
        &format!(
            "data get block {} {} {} Items[{{Slot:0b}}].count",
            CHEST.x, CHEST.y, CHEST.z
        ),
    )? + command_count(
        s,
        &format!(
            "data get block {} {} {} Items[{{Slot:1b}}].count",
            CHEST.x, CHEST.y, CHEST.z
        ),
    )?;
    let alpha_inventory = command_count(
        s,
        "data get entity Alpha Inventory[{id:\"minecraft:emerald\"}].count",
    )?;
    let bravo_inventory = command_count(
        s,
        "data get entity Bravo Inventory[{id:\"minecraft:emerald\"}].count",
    )?;
    let counted_total =
        chest_emerald + alpha_carried + bravo_carried + alpha_inventory + bravo_inventory;
    s.put(
        "two viewers: emeralds counted",
        format!(
            "chest {chest_emerald} + Alpha cursor {alpha_carried} + Bravo cursor \
             {bravo_carried} + Alpha inventory {alpha_inventory} + Bravo inventory \
             {bravo_inventory} = {counted_total}"
        ),
    );
    anyhow::ensure!(
        counted_total == 12,
        "two viewers: counted {counted_total} emeralds (chest {chest_emerald}, Alpha cursor \
         {alpha_carried}, Bravo cursor {bravo_carried}, Alpha inventory {alpha_inventory}, \
         Bravo inventory {bravo_inventory}), expected the 12 given"
    );
    // Alpha puts his half back beside Bravo's, so both cursors are empty again for what
    // follows, as they were before this phase.
    click(
        s,
        "two viewers: Alpha puts his half back in 1",
        "Alpha",
        1,
        0,
        ClickType::Pickup,
    )
    .await?;
    let alpha_carried = carried_item_count(s, "Alpha", emerald)?;
    let bravo_carried = carried_item_count(s, "Bravo", emerald)?;
    let alpha_slot1 = menu_item_count(s, "Alpha", &[1], emerald)?;
    let bravo_slot1 = menu_item_count(s, "Bravo", &[1], emerald)?;
    anyhow::ensure!(
        alpha_carried == 0 && bravo_carried == 0 && alpha_slot1 == 12 && bravo_slot1 == 12,
        "two viewers: Alpha putting his half back in 1 left Alpha's cursor {alpha_carried}, \
         Bravo's {bravo_carried}, and slot 1 at {alpha_slot1} for Alpha and {bravo_slot1} \
         for Bravo (expected 0, 0, 12, 12)"
    );
    close(s, "two viewers: Bravo closes", "Bravo").await?;
    close(s, "two viewers: Alpha closes", "Alpha").await?;

    // ---- Refusals ------------------------------------------------------------------------
    open(s, "locked chest", "Alpha", LOCKED).await?;
    open(s, "blocked chest", "Alpha", BLOCKED).await?;

    // ---- Spectator -----------------------------------------------------------------------
    s.quietly("gamemode spectator Alpha").await?;
    open(s, "spectator opens chest", "Alpha", CHEST).await?;
    click(s, "spectator click", "Alpha", 1, 0, ClickType::Pickup).await?;
    close(s, "spectator closes chest", "Alpha").await?;
    s.quietly("gamemode survival Alpha").await?;

    // ---- Removed while open --------------------------------------------------------------
    open(s, "open the chest that goes away", "Alpha", VICTIM).await?;
    s.rcon("setblock 0 -60 2 minecraft:air").await?;

    // ---- Furnace (M9b D30): its menu opens on both servers ---------------------------------
    // Before the menus Plank lacks, so both window counters agree. First with an empty hand,
    // then holding a block (the menu opens, so nothing is placed).
    s.quietly("clear Alpha").await?;
    open(s, "furnace", "Alpha", FURNACE).await?;
    close_quietly(s, "Alpha").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.settle().await?;
    s.quietly("give Alpha minecraft:oak_planks 1").await?;
    open(s, "furnace with a block in hand", "Alpha", FURNACE).await?;
    close_quietly(s, "Alpha").await?;

    // ---- Loot table, then the workstation menus ----------------------
    s.quietly("clear Alpha").await?;
    // A spear in hand (attack_animation stab): the swings viewers see when it opens a chest.
    s.quietly("give Alpha minecraft:wooden_spear 1").await?;
    s.session("Alpha")?.set_carried_item(0).await?;
    s.settle().await?;
    open(s, "open chest with a spear in hand", "Alpha", CHEST).await?;
    close(s, "close chest with a spear in hand", "Alpha").await?;
    s.quietly("clear Alpha").await?;
    open(s, "loot table chest", "Alpha", LOOT).await?;
    close_quietly(s, "Alpha").await?;
    for (label, pos) in [
        ("loot table chest (ancient city)", LOOT_CHEST),
        ("loot table barrel", LOOT_BARREL),
        ("loot table shulker box", LOOT_SHULKER),
        ("loot table dispenser", LOOT_DISPENSER),
        ("loot table hopper", LOOT_HOPPER),
    ] {
        open(s, label, "Alpha", pos).await?;
        close_quietly(s, "Alpha").await?;
    }
    for (label, pos) in [
        ("stonecutter", STONECUTTER),
        ("smithing table", SMITHING),
        ("loom", LOOM),
    ] {
        open(s, label, "Alpha", pos).await?;
        close_quietly(s, "Alpha").await?;
    }

    // ---- Stonecutter shift-click into a nearly full inventory ------------------------------
    // Every slot full of dirt except hotbar 8 (63 cobblestone slabs, room for one) and
    // hotbar 0 (the stone input): shifting the slab result (2) moves one slab in and drops
    // the other at Alpha's feet, which Bravo sees spawn.
    s.quietly("clear Alpha").await?;
    for slot in 0..36 {
        let name = if slot < 9 {
            format!("hotbar.{slot}")
        } else {
            format!("inventory.{}", slot - 9)
        };
        s.quietly(&format!(
            "item replace entity Alpha {name} with minecraft:dirt 64"
        ))
        .await?;
    }
    s.quietly("item replace entity Alpha hotbar.0 with minecraft:stone 10")
        .await?;
    s.quietly("item replace entity Alpha hotbar.8 with minecraft:cobblestone_slab 63")
        .await?;
    open(s, "stonecutter (nearly full)", "Alpha", STONECUTTER).await?;
    // Hotbar 0 is menu slot 29.
    click(
        s,
        "stonecutter: stone into the input",
        "Alpha",
        29,
        0,
        ClickType::QuickMove,
    )
    .await?;
    // The input left hotbar 0 empty: fill it again, or the second slab goes there.
    s.quietly("item replace entity Alpha hotbar.0 with minecraft:dirt 64")
        .await?;
    let window = s.view("Alpha")?.open.expect("the stonecutter is open");
    step!(s, "stonecutter: select cobblestone slab", "Alpha", |p| p
        .send(&ContainerButtonClick {
            container_id: VarInt(window),
            button_id: VarInt(2),
        }));
    click(
        s,
        "stonecutter: shift the result (one drops)",
        "Alpha",
        1,
        0,
        ClickType::QuickMove,
    )
    .await?;
    anyhow::ensure!(
        s.report
            .get("stonecutter: shift the result (one drops) @Bravo")
            .is_some_and(|row| row.contains("add_entity")),
        "stonecutter: nothing dropped"
    );
    close_quietly(s, "Alpha").await?;
    // What was dropped lies where Alpha respawns below.
    s.quietly("kill @e[type=minecraft:item]").await?;

    // ---- Death with a crafting table open ---------------------------------------------------
    // A log in the grid and seven diamonds on the cursor: dying drops both at the death
    // spot (Bravo sees them spawn), and the respawned inventory is empty. Far from the
    // spawn and the cross-load: the respawned Alpha neither re-sees nor re-picks the drops.
    // The kill step is unordered: the death, the drops and the auto-respawn interleave
    // differently per server.
    s.quietly("clear Alpha").await?;
    s.quietly("tp Alpha 20.5 -60 20.5 0 90").await?;
    s.quietly("tp Bravo 23.5 -60 20.5 90 0").await?;
    s.quietly("setblock 21 -60 20 minecraft:crafting_table")
        .await?;
    s.quietly("give Alpha minecraft:oak_log 1").await?;
    s.quietly("give Alpha minecraft:diamond 7").await?;
    open(s, "crafting table", "Alpha", BlockPos::new(21, FLOOR, 20)).await?;
    // Hotbar 0 and 1 are menu slots 37 and 38 in the crafting table menu.
    click(
        s,
        "table: log to the cursor",
        "Alpha",
        37,
        0,
        ClickType::Pickup,
    )
    .await?;
    click(
        s,
        "table: log into the grid",
        "Alpha",
        1,
        0,
        ClickType::Pickup,
    )
    .await?;
    click(
        s,
        "table: diamonds to the cursor",
        "Alpha",
        38,
        0,
        ClickType::Pickup,
    )
    .await?;
    // Alpha waits on the death screen and clicks respawn once both drops lie on the floor, a
    // few ticks after the kill and before the 20 ticks after which the dead player leaves the
    // level. When the drops are sent again is each
    // server's chunk sender's (known-differences: `Chunk sending`).
    s.session("Alpha")?.stay_dead();
    let marks = s.begin();
    s.command("kill Alpha")?;
    s.command_until(
        "execute if entity @e[type=minecraft:item,x=20.5,y=-60,z=20.5,distance=..8,\
         nbt={OnGround:1b}]",
        |answer| answer.contains("Count: 2"),
    )
    .await?;
    s.session("Alpha")?
        .press_respawn(Duration::from_secs(10))
        .await?;
    s.end_unordered("die with a crafting table open", &marks)
        .await?;
    // The drops leave the world broken again, so the cross-load joins see none of them.
    s.quietly("kill @e[type=minecraft:item]").await?;
    Ok(())
}

async fn containers_report(server: &Server) -> Report {
    let mut s = container_script(server, &["Alpha", "Bravo"]);
    run_script(&mut s, "containers", async |s| containers(s).await).await;
    s.finish().await.unwrap()
}

// ---- Cross-load ------------------------------------------------------------------------------

/// A stack `plank-items` cannot decode (an item sub-predicate in `can_break`): Plank keeps it
/// as a locked slot (D19).
const LOCKED_STACK: &str = r#"minecraft:stone[minecraft:can_break={blocks:"minecraft:dirt",predicates:{"minecraft:custom_data":{a:1b}}}]"#;

/// Paper-only setup of the cross-load: Alpha's items, equipment, ender items and recipe
/// book, and the three containers.
fn crossload_setup() -> Vec<String> {
    let mut commands: Vec<String> = [
        "clear Alpha",
        r#"give Alpha minecraft:diamond_sword[minecraft:damage=9,minecraft:enchantments={"minecraft:sharpness":2}] 1"#,
        "give Alpha minecraft:oak_log 13",
        r#"give Alpha minecraft:stone[minecraft:custom_name={text:"Red",color:"red",bold:true}] 3"#,
        r#"give Alpha minecraft:potion[minecraft:potion_contents={potion:"minecraft:swiftness"}] 1"#,
        r#"give Alpha minecraft:written_book[minecraft:written_book_content={title:"T",author:"A",pages:["p"]}] 1"#,
        r#"give Alpha minecraft:firework_rocket[minecraft:fireworks={flight_duration:2,explosions:[{shape:"star",colors:[16711680]}]}] 2"#,
        r#"give Alpha minecraft:stone[minecraft:attribute_modifiers=[{type:"minecraft:attack_damage",amount:2.0,operation:"add_value",id:"plank:test",slot:"mainhand"}]] 1"#,
        "item replace entity Alpha armor.head with minecraft:leather_helmet[minecraft:dyed_color=255]",
        "item replace entity Alpha weapon.offhand with minecraft:shield",
        "item replace entity Alpha enderchest.1 with minecraft:dirt 4",
        r#"setblock 0 -60 -2 minecraft:chest[facing=north]{Items:[{Slot:0b,id:"minecraft:oak_log",count:3},{Slot:1b,id:"minecraft:potion",count:1,components:{"minecraft:potion_contents":{potion:"minecraft:healing"}}},{Slot:5b,id:"minecraft:shulker_box",count:1,components:{"minecraft:container":[{slot:0,item:{id:"minecraft:stone",count:2}}]}}]}"#,
        "setblock 2 -60 -2 minecraft:ender_chest[facing=north]",
        "recipe give Alpha minecraft:stick",
    ]
    .iter()
    .map(|c| (*c).to_owned())
    .collect();
    commands.push(format!(
        "item replace entity Alpha enderchest.0 with {LOCKED_STACK}"
    ));
    commands.push(
        r#"setblock -2 -60 -2 minecraft:chest[facing=north]{Items:[{Slot:0b,id:"minecraft:stone",count:1,components:{"minecraft:can_break":{blocks:"minecraft:dirt",predicates:{"minecraft:custom_data":{a:1b}}}}},{Slot:1b,id:"minecraft:stone",count:2}]}"#
            .to_owned(),
    );
    commands
}

/// Alpha joins and opens the three cross-load containers; rows `<prefix> ...`. With
/// `locked_clicks`, Alpha also picks up and puts back the locked stack of chest Y.
async fn crossload_views(s: &mut Script<'_>, prefix: &str, locked_clicks: bool) -> Result<()> {
    s.join("Alpha").await?;
    s.put_join("Alpha", &format!("{prefix} join"), Options::default())?;
    let book = s
        .events_of("Alpha", 0, Options { recipes: true })?
        .into_iter()
        .filter(|l| {
            l.starts_with("recipe_book_add replace") || l.starts_with("recipe_book_settings")
        })
        .collect::<Vec<_>>();
    s.put(format!("{prefix} recipe book @Alpha"), book.join(" | "));
    s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
    open(s, &format!("{prefix} open chest X"), "Alpha", CHEST_X).await?;
    close(s, &format!("{prefix} close chest X"), "Alpha").await?;
    open(s, &format!("{prefix} open chest Y"), "Alpha", CHEST_Y).await?;
    if locked_clicks {
        click(
            s,
            &format!("{prefix} take the locked stack"),
            "Alpha",
            0,
            0,
            ClickType::Pickup,
        )
        .await?;
        click(
            s,
            &format!("{prefix} put the locked stack back"),
            "Alpha",
            0,
            0,
            ClickType::Pickup,
        )
        .await?;
    }
    close(s, &format!("{prefix} close chest Y"), "Alpha").await?;
    open(s, &format!("{prefix} open ender chest"), "Alpha", ENDER_X).await?;
    close(s, &format!("{prefix} close ender chest"), "Alpha").await?;
    Ok(())
}

/// Phase A, on the Paper that ran the container script: the setup, a quit (saved), then the
/// views of the saved state.
async fn crossload_paper_setup(s: &mut Script<'_>) -> Result<()> {
    for command in crossload_setup() {
        let answer = s.quietly(&command).await?;
        println!("setup `{command}`: {}", answer.trim());
    }
    s.session("Alpha")?.set_carried_item(3).await?;
    s.settle().await?;
    s.quit("Alpha").await?;
    s.quit("Bravo").await?;
    crossload_views(s, "crossload Paper-saved", true).await?;
    s.quit("Alpha").await
}

/// Phase B, Plank on Paper's world: the same views, then changes (a stack into chest X, the
/// hand swap, another selected slot), a quit, and the views of what Plank saved.
async fn crossload_plank(s: &mut Script<'_>) -> Result<()> {
    crossload_views(s, "crossload Paper-saved", true).await?;
    s.quit("Alpha").await?;
    s.join("Alpha").await?;
    s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            CHEST_X,
            direction::UP,
            [0.5, 1.0, 0.5],
        )
        .await?;
    s.settle().await?;
    let window = s.open_menu("Alpha")?;
    // Hotbar 1 (the oak logs) is menu slot 55 of a 3-row chest.
    s.session("Alpha")?
        .click(&blind(window, 55, 0, ClickType::QuickMove))
        .await?;
    s.settle().await?;
    s.session("Alpha")?.close(window).await?;
    s.session("Alpha")?.swap_hands().await?;
    s.session("Alpha")?.set_carried_item(5).await?;
    s.settle().await?;
    s.quit("Alpha").await?;
    crossload_views(s, "crossload Plank-saved", false).await?;
    s.quit("Alpha").await
}

/// Phase C, Paper on Plank's world: the views of what Plank saved.
async fn crossload_paper_reads(s: &mut Script<'_>) -> Result<()> {
    crossload_views(s, "crossload Plank-saved", false).await?;
    s.quit("Alpha").await
}

/// The `Slot` 0 entry of a list of `ItemStackWithSlot` compounds, as text.
fn slot_entry(items: Option<&[Tag]>, slot: i8) -> String {
    items
        .unwrap_or_default()
        .iter()
        .find(|t| matches!(t, Tag::Compound(c) if c.byte("Slot") == Some(slot)))
        .map_or_else(|| "<none>".to_owned(), |t| format!("{t:?}"))
}

/// What a world holds for the cross-load: Alpha's player file keys and the locked entries.
fn disk_rows(world: &Path) -> Vec<(String, String)> {
    let uuid = offline_uuid("Alpha");
    let file = world
        .join("players")
        .join("data")
        .join(format!("{uuid}.dat"));
    let player: Compound = plank_anvil::nbt_file::read_gzip_nbt(&file)
        .ok()
        .flatten()
        .unwrap_or_default();
    let region = world.join("dimensions/minecraft/overworld/region");
    let chunk_y = world_scan::chunk_records(&region)
        .ok()
        .and_then(|records| {
            records
                .into_iter()
                .find(|(pos, _)| pos.x == -1 && pos.z == -1)
                .and_then(|(_, record)| record.nbt().cloned())
        })
        .unwrap_or_default();
    let chest_y = chunk_y
        .list("block_entities")
        .unwrap_or_default()
        .iter()
        .find_map(|t| match t {
            Tag::Compound(c)
                if c.int("x") == Some(CHEST_Y.x)
                    && c.int("y") == Some(CHEST_Y.y)
                    && c.int("z") == Some(CHEST_Y.z) =>
            {
                Some(c.clone())
            }
            _ => None,
        })
        .unwrap_or_default();
    vec![
        (
            "disk: locked ender item (EnderItems slot 0)".to_owned(),
            slot_entry(player.list("EnderItems"), 0),
        ),
        (
            "disk: locked stack of chest Y (Items slot 0)".to_owned(),
            slot_entry(chest_y.list("Items"), 0),
        ),
    ]
}

/// A locked stack (D19) is shown as its bare item.
const WHY_LOCKED_BARE: &str = "Plank keeps a stack it cannot decode (here an item \
    sub-predicate in can_break) as a locked slot and shows the bare item, id and count \
    (D19, known difference \"Locked stacks\"); Paper sends the whole stack";
/// Clicks on a locked stack are refused.
const WHY_LOCKED_REFUSED: &str = "Plank refuses every click touching a locked slot and \
    resyncs the whole menu (content and Paper's off-hand slot); Paper picks the stack up and \
    puts it back (D19)";
/// The ender chest after the two refusals.
const WHY_LOCKED_AFTER_REFUSAL: &str = "The locked stack shown bare (D19), and window 0's \
    state id is two ahead on Plank after the two refusal resyncs of WHY_LOCKED_REFUSED";
/// Bravo is sent the respawned Alpha's data twice: when it starts to see it and with the
/// first change after that. In the second one Plank sends entity data index 16, the player's
/// skin parts (127, every part shown), again along with the health, where Paper sends the
/// health alone. It draws nothing new on the client.
/// known-differences: `Skin parts after a respawn`.
const PLANK_RESPAWN_HEALTH: &str = "entity_data Alpha [9=Float(20.0), 16=Byte(127)]";
/// Paper's second line where Plank sends [`PLANK_RESPAWN_HEALTH`] again.
const PAPER_RESPAWN_HEALTH: &str = "entity_data Alpha [9=Float(20.0)]";
/// The row Bravo sees Alpha's death in.
const DEATH_SEEN: &str = "die with a crafting table open @Bravo";

/// Writes Plank's second [`PLANK_RESPAWN_HEALTH`] line as Paper's, only when Paper sent each of
/// the two lines once and Plank the first one twice. Sometimes equal: whether Bravo sees Alpha
/// before that first change is the tracker's tick, so there is no check that the pin is needed.
fn without_respawn_skin_parts(paper: &str, plank: &mut String) {
    let count = |row: &str, wanted: &str| row.split(" | ").filter(|line| *line == wanted).count();
    let counts = |row: &str| {
        [
            count(row, PLANK_RESPAWN_HEALTH),
            count(row, PAPER_RESPAWN_HEALTH),
        ]
    };
    if counts(paper) != [1, 1] || counts(plank) != [2, 0] {
        return;
    }
    let mut lines: Vec<&str> = plank.split(" | ").collect();
    if let Some(at) = lines.iter().rposition(|line| *line == PLANK_RESPAWN_HEALTH) {
        lines[at] = PAPER_RESPAWN_HEALTH;
    }
    // The row is a sorted set of lines.
    lines.sort_unstable();
    *plank = lines.join(" | ");
}

#[test]
fn only_the_respawn_skin_parts_are_folded() {
    let row = |lines: &[&str]| {
        let mut lines = lines.to_vec();
        lines.sort_unstable();
        lines.join(" | ")
    };
    let folded = |paper: &str, plank: &str| {
        let mut plank = plank.to_owned();
        without_respawn_skin_parts(paper, &mut plank);
        plank
    };
    let paper = row(&["sound 1", PLANK_RESPAWN_HEALTH, PAPER_RESPAWN_HEALTH]);
    let plank = row(&["sound 1", PLANK_RESPAWN_HEALTH, PLANK_RESPAWN_HEALTH]);
    assert_ne!(plank, paper);
    assert_eq!(folded(&paper, &plank), paper);
    // Equal sides stay equal.
    assert_eq!(folded(&paper, &paper), paper);
    // Another line of the row, another value, a line too few or too many stay different.
    let other = "entity_data Alpha [9=Float(19.0), 16=Byte(127)]";
    for plank in [
        row(&["sound 2", PLANK_RESPAWN_HEALTH, PLANK_RESPAWN_HEALTH]),
        row(&["sound 1", PLANK_RESPAWN_HEALTH, other]),
        row(&["sound 1", PLANK_RESPAWN_HEALTH]),
        row(&[
            "sound 1",
            PLANK_RESPAWN_HEALTH,
            PLANK_RESPAWN_HEALTH,
            PLANK_RESPAWN_HEALTH,
        ]),
    ] {
        assert_ne!(folded(&paper, &plank), paper, "{plank}");
    }
    let docs = include_str!("../../../docs/known-differences.md");
    assert!(
        docs.lines()
            .any(|l| l.starts_with("| Skin parts after a respawn |") && l.ends_with("| Open |"))
    );
}

/// The row Alpha sees its own death in.
const OWN_DEATH: &str = "die with a crafting table open @Alpha";
/// Where the menu's two stacks drop: the dead player's eye height, a little lower.
const DROPPED_AT: &str = "(20.50, -58.68, 20.50)";
/// What [`drop_spawns`] reads when each of the two drops is sent at the death and once more
/// after the respawn.
const SENT_TWICE: &str = "E1: 2, E2: 2";

/// The position of an item spawn line `add_entity E<n> type 74 at (x, y, z)…` of one of the
/// two drops: the entity part, the three coordinates and what follows them.
fn drop_spawn(line: &str) -> Option<(&str, [&str; 3], &str)> {
    let (entity, at) = line.split_once(" type 74 at (")?;
    if entity != "add_entity E1" && entity != "add_entity E2" {
        return None;
    }
    let (at, rest) = at.split_once(')')?;
    let mut parts = at.split(", ");
    Some((entity, [parts.next()?, parts.next()?, parts.next()?], rest))
}

/// `row` with x and z of the two drops' second spawn hidden: the one after the respawn, when
/// they lie on the floor. Where they lie is drawn (the motion `Player.drop` gives a menu's
/// stack, `LivingEntity.createItemStackToDrop`); their height stays compared, and so does the
/// spawn at [`DROPPED_AT`].
fn without_drawn_drop_places(row: &str) -> String {
    let mut lines: Vec<String> = row
        .split(" | ")
        .map(|line| match drop_spawn(line) {
            Some((entity, [x, y, z], rest)) if format!("({x}, {y}, {z})") != DROPPED_AT => {
                format!("{entity} type 74 at (~, {y}, ~){rest}")
            }
            _ => line.to_owned(),
        })
        .collect();
    // The row is a sorted set of lines, sorted before the places were hidden.
    lines.sort();
    lines.join(" | ")
}

/// How often `row` spawns each of the two drops.
fn drop_spawns(row: &str) -> String {
    let count = |drop: &str| {
        row.split(" | ")
            .filter(|line| drop_spawn(line).is_some_and(|(entity, ..)| entity == drop))
            .count()
    };
    format!(
        "E1: {}, E2: {}",
        count("add_entity E1"),
        count("add_entity E2")
    )
}

#[test]
fn only_x_and_z_of_drops_sent_again_are_hidden() {
    let first = format!("add_entity E1 type 74 at {DROPPED_AT}");
    let row = format!(
        "add_entity Bravo type 161 at (23.50, -60.00, 20.50) | {first} | add_entity E1 type 74 at \
         (20.58, -60.00, 20.52) | add_entity E2 type 74 at {DROPPED_AT} | add_entity E2 type 74 \
         at (20.47, -59.14, 20.44) | remove [E1]"
    );
    assert_eq!(
        without_drawn_drop_places(&row),
        format!(
            "add_entity Bravo type 161 at (23.50, -60.00, 20.50) | {first} | add_entity E1 type \
             74 at (~, -60.00, ~) | add_entity E2 type 74 at {DROPPED_AT} | add_entity E2 type 74 \
             at (~, -59.14, ~) | remove [E1]"
        )
    );
    assert_eq!(drop_spawns(&row), SENT_TWICE);
    // A second spawn whose drawn x sorts before the first spawn's reads the same as one that
    // sorts after it.
    let spawns = |x: &str| {
        let mut lines = [
            format!("add_entity E1 type 74 at {DROPPED_AT}"),
            format!("add_entity E1 type 74 at ({x}, -60.00, 20.50)"),
        ];
        lines.sort();
        lines.join(" | ")
    };
    assert_ne!(spawns("20.44"), spawns("20.58"));
    assert_eq!(
        without_drawn_drop_places(&spawns("20.44")),
        without_drawn_drop_places(&spawns("20.58"))
    );
    // A drop that is not sent again shows.
    let once = format!("{first} | add_entity E2 type 74 at {DROPPED_AT}");
    assert_eq!(drop_spawns(&once), "E1: 1, E2: 1");
    assert_ne!(drop_spawns(&once), SENT_TWICE);
}

/// Paper and Plank differences of [`containers_differential`].
const KNOWN_CONTAINERS: &[Known] = &[
    Known {
        label: "crossload Paper-saved open chest Y @Alpha",
        paper: Expect::Is(
            r#"sound 248 source 4 at (-12, -476, -12) volume 0.5 | open_screen w2 type 2 TextComponent { content: Translatable { key: "container.chest", args: [], fallback: None } } | content w2 s1 n63 [0=<raw 010101000f010102090000000101040800067b613a31627d>, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s6 #45 1 shield | block (-2, -60, -2) 5544 | block (-2, -59, -2) 0 | block_event (-2, -60, -2) 1 1 block 245 | ack 2"#,
        ),
        plank: Expect::Is(
            r#"sound 248 source 4 at (-12, -476, -12) volume 0.5 | open_screen w2 type 2 TextComponent { content: Translatable { key: "container.chest", args: [], fallback: None } } | content w2 s1 n63 [0=1 stone, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s6 #45 1 shield | block (-2, -60, -2) 5544 | block (-2, -59, -2) 0 | block_event (-2, -60, -2) 1 1 block 245 | ack 2"#,
        ),
        why: WHY_LOCKED_BARE,
    },
    Known {
        label: "crossload Paper-saved take the locked stack @Alpha",
        paper: Expect::Is(
            "slot w2 s2 #0 - | cursor <raw 010101000f010102090000000101040800067b613a31627d>",
        ),
        plank: Expect::Is(
            r#"content w2 s2 n63 [0=1 stone, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s7 #45 1 shield"#,
        ),
        why: WHY_LOCKED_REFUSED,
    },
    Known {
        label: "crossload Paper-saved put the locked stack back @Alpha",
        paper: Expect::Is("slot w2 s3 #0 <raw 010101000f010102090000000101040800067b613a31627d>"),
        plank: Expect::Is(
            r#"content w2 s3 n63 [0=1 stone, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s8 #45 1 shield"#,
        ),
        why: WHY_LOCKED_REFUSED,
    },
    Known {
        label: "crossload Paper-saved open ender chest @Alpha",
        paper: Expect::Is(
            r#"sound 416 source 4 at (20, -476, -12) volume 0.5 | open_screen w3 type 2 TextComponent { content: Translatable { key: "container.enderchest", args: [], fallback: None } } | content w3 s1 n63 [0=<raw 010101000f010102090000000101040800067b613a31627d>, 1=4 dirt, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s7 #45 1 shield | block (2, -60, -2) 11731 | block (2, -59, -2) 0 | block_event (2, -60, -2) 1 1 block 455 | ack 3"#,
        ),
        plank: Expect::Is(
            r#"sound 416 source 4 at (20, -476, -12) volume 0.5 | open_screen w3 type 2 TextComponent { content: Translatable { key: "container.enderchest", args: [], fallback: None } } | content w3 s1 n63 [0=1 stone, 1=4 dirt, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s9 #45 1 shield | block (2, -60, -2) 11731 | block (2, -59, -2) 0 | block_event (2, -60, -2) 1 1 block 455 | ack 3"#,
        ),
        why: WHY_LOCKED_AFTER_REFUSAL,
    },
    Known {
        label: "crossload Plank-saved open chest Y @Alpha",
        paper: Expect::Is(
            r#"sound 248 source 4 at (-12, -476, -12) volume 0.5 | open_screen w2 type 2 TextComponent { content: Translatable { key: "container.chest", args: [], fallback: None } } | content w2 s1 n63 [0=<raw 010101000f010102090000000101040800067b613a31627d>, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 shield, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s6 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | block (-2, -60, -2) 5544 | block (-2, -59, -2) 0 | block_event (-2, -60, -2) 1 1 block 245 | ack 2"#,
        ),
        plank: Expect::Is(
            r#"sound 248 source 4 at (-12, -476, -12) volume 0.5 | open_screen w2 type 2 TextComponent { content: Translatable { key: "container.chest", args: [], fallback: None } } | content w2 s1 n63 [0=1 stone, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 shield, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s6 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | block (-2, -60, -2) 5544 | block (-2, -59, -2) 0 | block_event (-2, -60, -2) 1 1 block 245 | ack 2"#,
        ),
        why: WHY_LOCKED_BARE,
    },
    Known {
        label: "crossload Plank-saved open ender chest @Alpha",
        paper: Expect::Is(
            r#"sound 416 source 4 at (20, -476, -12) volume 0.5 | open_screen w3 type 2 TextComponent { content: Translatable { key: "container.enderchest", args: [], fallback: None } } | content w3 s1 n63 [0=<raw 010101000f010102090000000101040800067b613a31627d>, 1=4 dirt, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 shield, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s7 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | block (2, -60, -2) 11731 | block (2, -59, -2) 0 | block_event (2, -60, -2) 1 1 block 455 | ack 3"#,
        ),
        plank: Expect::Is(
            r#"sound 416 source 4 at (20, -476, -12) volume 0.5 | open_screen w3 type 2 TextComponent { content: Translatable { key: "container.enderchest", args: [], fallback: None } } | content w3 s1 n63 [0=1 stone, 1=4 dirt, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 shield, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s7 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | block (2, -60, -2) 11731 | block (2, -59, -2) 0 | block_event (2, -60, -2) 1 1 block 455 | ack 3"#,
        ),
        why: WHY_LOCKED_BARE,
    },
];

#[test]
#[ignore = "differential: needs Docker (two throwaway Papers)"]
fn containers_differential() {
    log_to_stdout();
    let (
        (paper_containers, paper_saved, disk_p, plank_crossload, disk_k, paper_reads),
        plank_containers,
    ) = side_by_side(
        |started| {
            // Paper: the container script, then phase A of the cross-load on the same server.
            let (paper_containers, paper_saved, world_p) = {
                let dir = tempfile::tempdir().unwrap();
                let server = Server::paper(&dir.path().join("new")).unwrap();
                started.now();
                server.prepare().unwrap();
                let (containers, saved) = runtime().block_on(async {
                    let mut s = container_script(&server, &["Alpha", "Bravo"]);
                    run_script(&mut s, "containers", async |s| containers(s).await).await;
                    run_script(&mut s, "crossload A", async |s| {
                        crossload_paper_setup(s).await
                    })
                    .await;
                    let report = s.finish().await.unwrap();
                    split(report, "crossload ")
                });
                (containers, saved, server.stop().unwrap())
            };
            let disk_p = disk_rows(world_p.path());
            // Plank on a copy of Paper's world (phase B).
            let (plank_crossload, world_k) = {
                let copy = plank_testkit::harness::TempWorld::empty().unwrap();
                std::fs::remove_dir(copy.path()).unwrap();
                plank_testkit::fixtures::copy_tree(world_p.path(), copy.path()).unwrap();
                let server = Server::plank(copy).unwrap();
                let report = runtime().block_on(async {
                    let mut s = container_script(&server, &["Alpha"]);
                    run_script(&mut s, "crossload B", async |s| crossload_plank(s).await).await;
                    s.finish().await.unwrap()
                });
                (report, server.stop().unwrap())
            };
            let disk_k = disk_rows(world_k.path());
            // Paper on Plank's world (phase C).
            let paper_reads = {
                let server = Server::paper(world_k.path()).unwrap();
                runtime().block_on(async {
                    let mut s = container_script(&server, &["Alpha"]);
                    run_script(&mut s, "crossload C", async |s| {
                        crossload_paper_reads(s).await
                    })
                    .await;
                    s.finish().await.unwrap()
                })
            };
            (
                paper_containers,
                paper_saved,
                disk_p,
                plank_crossload,
                disk_k,
                paper_reads,
            )
        },
        // Plank: the container script on a new world, beside the Paper chain.
        || {
            let server = Server::plank_new().unwrap();
            server.prepare().unwrap();
            runtime().block_on(containers_report(&server))
        },
    );

    let mut paper = paper_containers;
    paper.rows.extend(paper_saved.rows.iter().cloned());
    paper.rows.extend(paper_reads.rows.iter().cloned());
    let mut plank = plank_containers;
    plank.rows.extend(plank_crossload.rows.iter().cloned());
    let mut all = rows(&paper, &plank);
    // Locked stacks: what Paper sends for them before and after the Plank session, and their
    // NBT entries on disk.
    for (before, after) in [
        (
            "crossload Paper-saved open chest Y @Alpha",
            "crossload Plank-saved open chest Y @Alpha",
        ),
        (
            "crossload Paper-saved open ender chest @Alpha",
            "crossload Plank-saved open ender chest @Alpha",
        ),
    ] {
        all.push(Row::new(
            format!("locked stacks Paper sends before and after a Plank session: {after}"),
            raw_slots(paper_saved.get(before).unwrap_or_default()),
            raw_slots(paper_reads.get(after).unwrap_or_default()),
        ));
    }
    for ((label, p), (_, k)) in disk_p.iter().zip(&disk_k) {
        all.push(Row::new(label.clone(), p.clone(), k.clone()));
    }
    let mut spawns = Vec::new();
    for row in all.iter_mut().filter(|row| row.label == OWN_DEATH) {
        for (side, value) in [("Paper", &mut row.paper), ("Plank", &mut row.plank)] {
            spawns.push(Row::new(
                format!("{OWN_DEATH}: spawns of each drop on {side}"),
                SENT_TWICE,
                drop_spawns(value),
            ));
            *value = without_drawn_drop_places(value);
        }
    }
    assert_eq!(spawns.len(), 2, "no row {OWN_DEATH}");
    let mut seen = 0;
    for row in all.iter_mut().filter(|row| row.label == DEATH_SEEN) {
        without_respawn_skin_parts(&row.paper, &mut row.plank);
        seen += 1;
    }
    assert_eq!(seen, 1, "no row {DEATH_SEEN}");
    all.extend(spawns);
    assert_rows("containers_differential", &all, KNOWN_CONTAINERS);
}

/// The slots of a row's container contents that `plank-items` could not read (`n=<raw ...>`).
fn raw_slots(row: &str) -> String {
    let mut out = Vec::new();
    let mut rest = row;
    while let Some(at) = rest.find("=<raw ") {
        let start = rest[..at].rfind([' ', '[']).map_or(0, |i| i + 1);
        let end = rest[at..].find('>').map_or(rest.len(), |i| at + i + 1);
        out.push(rest[start..end].to_owned());
        rest = &rest[end..];
    }
    if out.is_empty() {
        "<no unreadable slot>".to_owned()
    } else {
        out.join(", ")
    }
}

/// Splits `report` into the rows before the first label starting with `prefix` and the rest.
fn split(report: Report, prefix: &str) -> (Report, Report) {
    let at = report
        .rows
        .iter()
        .position(|(l, _)| l.starts_with(prefix))
        .unwrap_or(report.rows.len());
    let mut first = report;
    let rest = first.rows.split_off(at);
    (first, Report { rows: rest })
}

#[test]
fn raw_slots_are_picked_from_a_row() {
    assert_eq!(
        raw_slots("open | content w2 s1 n63 [0=<raw 0101>, 1=2 stone, 30=<raw ff>] carried -"),
        "0=<raw 0101>, 30=<raw ff>"
    );
    assert_eq!(
        raw_slots("content w2 s1 n63 [1=2 stone]"),
        "<no unreadable slot>"
    );
}

#[test]
fn counted_reads_a_data_get_count() {
    assert_eq!(
        counted("Alpha has the following entity data: 6").unwrap(),
        6
    );
    assert_eq!(
        counted("Block at [2, -60, 3] has the following block entity data: 6b").unwrap(),
        6
    );
    assert_eq!(
        counted("Alpha has the following entity data: [1, 2]").unwrap(),
        3
    );
    assert_eq!(
        counted("Alpha does not have the specified data").unwrap(),
        0
    );
    assert!(counted("Found multiple elements matching the path").is_err());
}

#[test]
fn locked_stack_setup_names_the_same_stack() {
    let setup = crossload_setup();
    assert!(setup.iter().any(|c| c.ends_with(LOCKED_STACK)));
    let chest = setup.iter().find(|c| c.starts_with("setblock -2")).unwrap();
    assert!(chest.contains(r#""minecraft:can_break":{blocks:"minecraft:dirt",predicates:{"minecraft:custom_data":{a:1b}}}"#));
}
