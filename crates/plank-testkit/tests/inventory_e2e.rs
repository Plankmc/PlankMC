//! M7 W5-R: items, inventories, containers and crafting end to end on an in-process Plank (no
//! Docker; M7+M8 design §4 "End to end").
//!
//! The same paths as `differential_inventory.rs` and `differential_recipes.rs` (the scripted
//! client, RCON, the game loop, the world on disk), so a regression is caught without a Paper
//! container: the join's window-0 sends, clicks and their answers, a crafting table with
//! Paper's full resend, recipe-book placement and Paper's `place_recipe` limiter, a chest that
//! keeps its items and the player's across a restart, an item thrown and picked up again, and
//! the drop and held-slot kicks.
//!
//! The pinned rows are Plank's for steps whose Paper counterpart in the differential suites
//! is equal (same packets, slots and state ids for the same kind of step); rows those suites
//! pin as known differences (`/give`'s fake item) are not asserted
//! here.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
#![allow(clippy::too_many_lines)]

use std::time::Duration;

use anyhow::Result;
use plank_protocol::packets::play::{ClickType, InteractionHand};
use plank_protocol::types::direction;
use plank_testkit::inventory_cases::{Options, PICKUP_WAIT, Report, Script, Server, blind, settle};
use plank_types::BlockPos;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// One recorded step of `$who`.
macro_rules! step {
    ($s:ident, $label:expr, $who:expr, |$p:ident| $body:expr) => {
        step!($s, $label, $who, Duration::ZERO, |$p| $body)
    };
    ($s:ident, $label:expr, $who:expr, $wait:expr, |$p:ident| $body:expr) => {{
        let marks = $s.begin();
        {
            let $p = $s.session($who)?;
            $body.await?;
        }
        if $wait > Duration::ZERO {
            $s.wait($wait).await?;
        }
        $s.end($label, &marks).await?;
    }};
}

/// Runs `script` on a new Plank and returns its report (a failed script panics with the rows
/// recorded so far).
fn run<F>(players: &[&'static str], options: Options, script: F) -> Report
where
    F: AsyncFnOnce(&mut Script<'_>) -> Result<()>,
{
    let server = Server::plank_new().unwrap();
    server.prepare().unwrap();
    runtime().block_on(async {
        let mut s = Script::new(&server, players, options).unwrap();
        if let Err(e) = script(&mut s).await {
            panic!("script failed: {e:#}\nrows so far: {:#?}", s.report.rows);
        }
        let report = s.finish().await.unwrap();
        for (label, value) in &report.rows {
            println!("ROW {label} => {value}");
        }
        report
    })
}

/// Asserts that row `label` (of player `who`) is exactly `expected`.
fn assert_row(report: &Report, label: &str, expected: &str) {
    let value = report
        .get(label)
        .unwrap_or_else(|| panic!("no row {label:?}; rows: {:#?}", report.rows));
    assert_eq!(value, expected, "row {label:?}");
}

/// The chest of the persistence test and its items.
const CHEST: BlockPos = BlockPos::new(2, -60, 3);
const CHEST_ITEMS: &str = r#"setblock 2 -60 3 minecraft:chest[facing=north]{Items:[{Slot:0b,id:"minecraft:oak_log",count:7},{Slot:13b,id:"minecraft:diamond_sword",count:1,components:{"minecraft:damage":3}}]}"#;

async fn open_chest(s: &mut Script<'_>, label: &str) -> Result<()> {
    step!(s, label, "Alpha", |p| p.use_item_on(
        InteractionHand::MainHand,
        CHEST,
        direction::UP,
        [0.5, 1.0, 0.5]
    ));
    Ok(())
}

/// The last container content of a menu other than window 0 in a row, without its window id.
fn container_content(row: &str) -> String {
    row.split(" | ")
        .filter(|l| l.starts_with("content w") && !l.starts_with("content w0 "))
        .last()
        .and_then(|l| l.splitn(3, ' ').nth(2))
        .unwrap_or_else(|| panic!("no container content in {row:?}"))
        .to_owned()
}

#[test]
fn chest_and_inventory_survive_a_restart() {
    let server = Server::plank_new().unwrap();
    server.prepare().unwrap();
    let first = runtime().block_on(async {
        let mut s = Script::new(&server, &["Alpha"], Options::default()).unwrap();
        let r: Result<()> = async {
            s.join("Alpha").await?;
            s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
            s.quietly(CHEST_ITEMS).await?;
            s.quietly("give Alpha minecraft:stone 32").await?;
            s.session("Alpha")?.set_carried_item(8).await?;
            open_chest(&mut s, "open").await?;
            let w = s.open_menu("Alpha")?;
            step!(s, "log to the player", "Alpha", |p| p.click(&blind(
                w,
                0,
                0,
                ClickType::QuickMove
            )));
            step!(s, "stone to the chest", "Alpha", |p| p.click(&blind(
                w,
                54,
                0,
                ClickType::QuickMove
            )));
            step!(s, "close", "Alpha", |p| p.close(w));
            open_chest(&mut s, "reopen").await?;
            Ok(())
        }
        .await;
        r.unwrap();
        s.finish().await.unwrap()
    });
    let world = server.stop().unwrap();
    let server = Server::plank(world).unwrap();
    let second = runtime().block_on(async {
        let mut s = Script::new(&server, &["Alpha"], Options::default()).unwrap();
        let r: Result<()> = async {
            s.join("Alpha").await?;
            let joined = s.events_of("Alpha", 0, Options::default())?;
            s.put("join", joined.join(" | "));
            s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
            open_chest(&mut s, "reopen after the restart").await?;
            Ok(())
        }
        .await;
        r.unwrap();
        s.finish().await.unwrap()
    });
    let before = first.get("reopen @Alpha").unwrap();
    let after = second.get("reopen after the restart @Alpha").unwrap();
    assert_eq!(
        container_content(before),
        container_content(after),
        "{before}\n{after}"
    );
    assert!(
        container_content(after)
            .starts_with("s1 n63 [0=32 stone, 13=1 diamond_sword {damage=Int(3)}, 62=7 oak_log]"),
        "{after}"
    );
    // The inventory as saved: the logs in hotbar 8 (window 0 slot 44).
    let join = second.get("join").unwrap();
    assert!(
        join.contains("content w0 s1 n46 [44=7 oak_log] carried -"),
        "{join}"
    );
    drop(server);
}

#[test]
fn join_and_window_zero_clicks() {
    let report = run(&["Alpha", "Bravo"], Options::default(), async |s| {
        s.join("Alpha").await?;
        s.put_join("Alpha", "join", Options::default())?;
        s.join("Bravo").await?;
        s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
        s.quietly("tp Bravo 3.5 -60 0.5 90 0").await?;
        s.quietly("give Alpha minecraft:dirt 33").await?;
        s.quietly("give Alpha minecraft:leather_helmet").await?;
        for (label, slot, button, input) in [
            ("take half", 36, 1, ClickType::Pickup),
            ("place all in 20", 20, 0, ClickType::Pickup),
            ("quick move 20", 20, 0, ClickType::QuickMove),
            ("quick move helmet", 37, 0, ClickType::QuickMove),
            ("take helmet", 5, 0, ClickType::Pickup),
            ("helmet back", 5, 0, ClickType::Pickup),
            ("swap 36 with the off-hand", 36, 40, ClickType::Swap),
        ] {
            step!(s, label, "Alpha", |p| p
                .click(&blind(0, slot, button, input)));
        }
        step!(s, "hand swap", "Alpha", |p| p.swap_hands());
        let stale = s.view("Alpha")?.state_id(0) - 1;
        step!(s, "stale state id", "Alpha", |p| p
            .click(&blind(0, 30, 0, ClickType::Pickup).state_id(stale)));
        step!(s, "slot -5", "Alpha", |p| p.click(&blind(
            0,
            -5,
            0,
            ClickType::Pickup
        )));
        Ok(())
    });
    for (label, expected) in JOIN_AND_CLICKS {
        assert_row(&report, label, expected);
    }
}

/// Rows of [`join_and_window_zero_clicks`] where Plank shows what Paper showed for the same
/// kind of step in `differential_inventory.rs`. Taking the helmet off removes its armor and
/// toughness modifiers, so the self and tracker rows carry the `update_attributes` with both
/// emptied lists, as Paper's "take helmet from 5" does there (M10 W1-AT).
const JOIN_AND_CLICKS: &[(&str, &str)] = &[
    (
        "join @Alpha",
        concat!(
            "held 0 | content w0 s1 n46 [] carried - | slot w0 s2 #45 - | content w0 s3 n46 [] ",
            "carried - | slot w0 s4 #45 - | attributes Alpha 13=3 [] 26=0.10000000149011612 [] ",
            "8=4.5 []"
        ),
    ),
    (
        "take half @Alpha",
        "slot w0 s7 #36 16 dirt | cursor 17 dirt",
    ),
    ("take half @Bravo", "equipment Alpha [0=16 dirt]"),
    ("place all in 20 @Alpha", "slot w0 s8 #20 17 dirt"),
    (
        "quick move 20 @Alpha",
        "slot w0 s9 #20 - | slot w0 s10 #36 33 dirt",
    ),
    ("quick move 20 @Bravo", "equipment Alpha [0=33 dirt]"),
    (
        "take helmet @Alpha",
        concat!(
            "slot w0 s13 #5 - | slot w0 s14 #0 - | slot w0 s15 #5 - | cursor 1 leather_helmet | ",
            "attributes Alpha 1=0 [] 2=0 []"
        ),
    ),
    (
        "take helmet @Bravo",
        "equipment Alpha [5=-] | attributes Alpha 1=0 [] 2=0 []",
    ),
    (
        "swap 36 with the off-hand @Alpha",
        "slot w0 s19 #36 - | slot w0 s20 #45 33 dirt",
    ),
    ("swap 36 with the off-hand @Bravo", "entity_event Alpha 55"),
    (
        "hand swap @Alpha",
        "slot w0 s21 #36 33 dirt | slot w0 s22 #45 -",
    ),
    ("hand swap @Bravo", "entity_event Alpha 55"),
    (
        "stale state id @Alpha",
        "content w0 s23 n46 [5=1 leather_helmet, 36=33 dirt] carried - | slot w0 s24 #45 -",
    ),
    ("slot -5 @Alpha", "-"),
    ("slot -5 @Bravo", "-"),
];

/// The display id of the single entry of the last `recipe_book_add` `who` received.
fn last_added_display(s: &Script<'_>, who: &str) -> i32 {
    let lines = s.events_of(who, 0, Options { recipes: true }).unwrap();
    let line = lines
        .iter()
        .rev()
        .find(|l| l.starts_with("recipe_book_add ["))
        .unwrap();
    line.trim_start_matches("recipe_book_add [")
        .split(':')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn crafting_table_recipe_book_and_place_recipe_limiter() {
    let report = run(&["Alpha"], Options { recipes: true }, async |s| {
        s.join("Alpha").await?;
        s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
        s.quietly("setblock 2 -60 -1 minecraft:crafting_table")
            .await?;
        s.quietly("recipe give Alpha minecraft:oak_planks").await?;
        let planks = last_added_display(s, "Alpha");
        s.quietly("recipe give Alpha minecraft:diamond_pickaxe")
            .await?;
        let pickaxe = last_added_display(s, "Alpha");
        s.quietly("give Alpha minecraft:oak_log 3").await?;
        step!(s, "open", "Alpha", |p| p.use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(2, -60, -1),
            direction::UP,
            [0.5, 1.0, 0.5]
        ));
        let w = s.open_menu("Alpha")?;
        step!(s, "place planks", "Alpha", |p| p
            .place_recipe(w, planks, false));
        step!(s, "take the result", "Alpha", |p| p.click(&blind(
            w,
            0,
            0,
            ClickType::Pickup
        )));
        step!(s, "ghost", "Alpha", |p| p.place_recipe(w, pickaxe, false));
        // Paper's limiter counts over 4 s: let the earlier packets age out first.
        s.wait(Duration::from_millis(4500)).await?;
        let marks = s.begin();
        for _ in 0..25 {
            s.session("Alpha")?.place_recipe(w, pickaxe, false).await?;
        }
        s.end("25 at once", &marks).await?;
        step!(s, "close", "Alpha", |p| p.close(w));
        Ok(())
    });
    for (label, expected) in CRAFTING {
        assert_row(&report, label, expected);
    }
    // The 20th and later packets within 4 s are dropped (Paper's `place_recipe` limiter, as
    // the differential showed: there 15 answers after 4 earlier packets in the window).
    let burst = report.get("25 at once @Alpha").unwrap();
    assert_eq!(burst.matches("ghost w").count(), 19, "{burst}");
}

/// Rows of [`crafting_table_recipe_book_and_place_recipe_limiter`] where Plank shows what
/// Paper showed for the same kind of step in `differential_recipes.rs`.
const CRAFTING: &[(&str, &str)] = &[
    (
        "open @Alpha",
        concat!(
            r#"open_screen w1 type 13 TextComponent { content: Translatable { key: "#,
            r#""container.crafting", args: [], fallback: None } } | content w1 s1 n46 "#,
            "[37=3 oak_log] carried - | slot w0 s6 #45 - | block (2, -60, -1) 6866 | ",
            "block (2, -59, -1) 0 | ack 1"
        ),
    ),
    (
        "place planks @Alpha",
        "slot w1 s2 #0 4 oak_planks | slot w1 s3 #1 1 oak_log | slot w1 s4 #37 2 oak_log",
    ),
    (
        "take the result @Alpha",
        concat!(
            "slot w1 s5 #0 - | content w1 s6 n46 [37=2 oak_log] carried 4 oak_planks | ",
            "slot w0 s7 #45 - | cursor 4 oak_planks"
        ),
    ),
    (
        "ghost @Alpha",
        concat!(
            "slot w1 s7 #0 - | ghost w1 CraftingShaped { width: 3, height: 3, ingredients: [",
            "Tag(Named(Identifier(minecraft:diamond_tool_materials))), ",
            "Tag(Named(Identifier(minecraft:diamond_tool_materials))), ",
            "Tag(Named(Identifier(minecraft:diamond_tool_materials))), Empty, ",
            "Tag(Direct([1083])), Empty, Empty, Tag(Direct([1083])), Empty], result: ",
            r#"ItemStack(EncodedStackTemplate(b"\xb3\x08\x01\0\0")), station: Item(417) }"#
        ),
    ),
];

#[test]
fn thrown_items_are_picked_up_again_and_drops_kick() {
    let report = run(&["Alpha", "Bravo"], Options::default(), async |s| {
        s.join("Alpha").await?;
        s.join("Bravo").await?;
        s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
        s.quietly("tp Bravo 3.5 -60 0.5 90 0").await?;
        s.quietly("give Alpha minecraft:stone 64").await?;
        step!(s, "held 0", "Alpha", |p| p.set_carried_item(0));
        step!(s, "Q drop", "Alpha", PICKUP_WAIT, |p| p.drop_item(false));
        step!(s, "throw from 36", "Alpha", PICKUP_WAIT, |p| p
            .click(&blind(0, 36, 0, ClickType::Throw)));
        step!(s, "held slot 9", "Bravo", |p| p.set_carried_item(9));
        step!(s, "25 drops at once", "Alpha", |p| async {
            for _ in 0..25 {
                p.drop_item(false).await?;
            }
            anyhow::Ok(())
        });
        Ok(())
    });
    for (label, expected) in DROPS {
        assert_row(&report, label, expected);
    }
    // Paper's drop limit: the 20th drop in one tick kicks (after its item spawned).
    let burst = report.get("25 drops at once @Alpha").unwrap();
    assert_eq!(burst.matches("add_entity").count(), 20, "{burst}");
    assert!(
        burst.ends_with("kicked You dropped your items too quickly (Hacking?)"),
        "{burst}"
    );
}

/// Rows of [`thrown_items_are_picked_up_again_and_drops_kick`] where Plank shows what Paper
/// showed for the same kind of step in `differential_inventory.rs`: a menu drop spawns during
/// the click (before its slot update) and swings the arm for viewers, and viewers see the
/// pickup's `remove_entities` before the collector's new equipment.
const DROPS: &[(&str, &str)] = &[
    (
        "Q drop @Alpha",
        "add_entity E1 type 74 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | \
            entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | slot w0 s6 #36 64 stone | \
            remove [E1]",
    ),
    (
        "Q drop @Bravo",
        "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 74 at (0.50, -58.68, 0.50) | \
            entity_data E1 [8=1 stone] | equipment Alpha [0=63 stone] | entity_data E1 [8=1 stone] | \
            take E1 by Alpha amount 1 | remove [E1] | equipment Alpha [0=64 stone]",
    ),
    (
        "throw from 36 @Alpha",
        "add_entity E1 type 74 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | \
            slot w0 s7 #36 63 stone | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | \
            slot w0 s8 #36 64 stone | remove [E1]",
    ),
    (
        "throw from 36 @Bravo",
        "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 74 at (0.50, -58.68, 0.50) | \
            entity_data E1 [8=1 stone] | equipment Alpha [0=63 stone] | entity_data E1 [8=1 stone] | \
            take E1 by Alpha amount 1 | remove [E1] | equipment Alpha [0=64 stone]",
    ),
    (
        "held slot 9 @Bravo",
        "kicked Invalid hotbar selection (Hacking?)",
    ),
];

/// Both waits fail at their limit: packets that never stop, and an awaited one that never
/// comes.
#[test]
fn a_reached_limit_fails_the_step() {
    let server = Server::plank_new().unwrap();
    server.prepare().unwrap();
    runtime().block_on(async {
        let mut s = Script::new(&server, &["Alpha"], Options::default()).unwrap();
        s.join("Alpha").await.unwrap();
        let marks = s.begin();
        let error = s.end_when("never", &marks, |_, _| false).await.unwrap_err();
        assert!(format!("{error:#}").contains("never"), "{error:#}");
        let mut rcon = server.connect().unwrap();
        let chatter = std::thread::spawn(move || {
            for _ in 0..40 {
                rcon.command("tellraw @a \"x\"").unwrap();
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let session = s.session("Alpha").unwrap();
        let limited = settle(session, Duration::from_millis(450), Duration::from_secs(2)).await;
        assert!(limited.is_err(), "the chatter never paused");
        chatter.join().unwrap();
    });
}
