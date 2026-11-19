//! M7 W5-R: items, the player inventory and containers on Plank and on a throwaway Paper 26.3,
//! driven by the same scripts (M7+M8 design §3 W5, §4; research `items-inventories.md` §7.2,
//! spikes S4 and S5).
//!
//! Each test runs one script against an in-process Plank and against a throwaway Paper (flat,
//! offline, spawn protection off) and compares what every player received after each step, as
//! normalised lines (`plank_testkit::inventory_cases`): stacks decoded with `plank-items`
//! (patches as maps), `stateId`s exact, entity ids by role, sound seeds and pitches ignored,
//! Paper's repeated lid events shown once per change.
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
//!   locked chest, a blocked chest, a spectator, a chest removed while open, a spear's swing,
//!   and the menus M7 does not open (loot-table chest, furnace, stonecutter, smithing table,
//!   loom; pinned), also with a block in hand. Then the saved-state cross-load: Paper saves a player
//!   (inventory, equipment, ender items, selected slot, recipe book) and containers, Plank
//!   loads them and must send the same join and open packets, Plank saves after changing
//!   them and Paper must read back what Plank showed; undecodable ("locked", D19) stacks stay
//!   byte-identical on disk and in Paper's packets.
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
//! cargo nextest run -p plank-testkit --features docker --test differential_inventory \
//!     --run-ignored all -j 1
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Each script is one linear sequence of steps.
#![allow(clippy::too_many_lines)]

use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_protocol::packets::play::{ClickType, InteractionHand};
use plank_protocol::types::direction;
use plank_testkit::interaction::Click;
use plank_testkit::inventory_cases::{
    Expect, JOIN_MESSAGE, Known, Options, PICKUP_WAIT, Report, Row, STONE_FLOOR, Script, Server,
    assert_rows, blind, rows,
};
use plank_testkit::stacks::stack;
use plank_testkit::world_scan;
use plank_types::{BlockPos, offline_uuid};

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

/// A started server whose script ran: Plank first (fast), then Paper.
fn on_both(script: impl Fn(&Server) -> Report) -> (Report, Report) {
    let plank = {
        let server = Server::plank_new().unwrap();
        server.prepare().unwrap();
        script(&server)
    };
    let paper = {
        let world = tempfile::tempdir().unwrap();
        let server = Server::paper(&world.path().join("new")).unwrap();
        server.prepare().unwrap();
        script(&server)
    };
    (paper, plank)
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
    // Two drops at the same spot: Paper merges the item entities, Plank does not (simplified
    // item entities, known difference).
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
    step!(s, "Charlie: held slot 9", "Charlie", |p| p
        .set_carried_item(9));
    s.join("Charlie").await?;
    s.quietly("give Charlie minecraft:dirt 64").await?;
    step!(s, "Charlie: 25 drops at once", "Charlie", |p| async {
        for _ in 0..25 {
            p.drop_item(false).await?;
        }
        anyhow::Ok(())
    });
    Ok(())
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

/// Paper plays an equip sound while the click sets the slot; Plank after the click.
const WHY_EQUIP_SOUND: &str = "Paper plays the equip sound while the click sets the armor or \
    off-hand slot, before the click's slot updates (and before the viewers' set_equipment); \
    Plank plays it after them. Not deliberate: left for the lead (menu engine / equipment)";
/// The equip sound order and the attributes of the helmet.
const WHY_EQUIP: &str = "Equip sound order as in WHY_EQUIP_SOUND; and Paper applies the \
    helmet's armor modifier (update_attributes to the player and its viewers), Plank does not \
    apply equipped item attributes (M7 W3 known difference)";
/// Equipped item attributes.
const WHY_ATTRIBUTES: &str = "Plank does not apply equipped item attribute modifiers, so it \
    sends no update_attributes (M7 W3 known difference)";
/// Menu drops spawn during the click on Paper.
const WHY_DROP_ORDER: &str = "Paper spawns an item dropped from a menu (THROW, a click \
    outside) during the click, so add_entity and its data come before the click's slot or \
    cursor update; Plank spawns menu drops at the next broadcast (WorldEvent::SpawnItem), \
    after it. Not deliberate: left for the lead (menu drops)";
/// No swing for menu drops.
const WHY_NO_SWING: &str = "Menu drops do not swing the arm on Plank (M7 W3 known difference)";
/// The pickup order seen by viewers.
const WHY_PICKUP_ORDER: &str = "When a player picks an item up, Paper sends remove_entities \
    before the collector's set_equipment (its equipment check runs in the next entity tick); \
    Plank sends set_equipment first. Not deliberate: left for the lead (item pickup)";
/// Both of the above.
const WHY_MENU_DROP_SEEN: &str = "Menu drops do not swing the arm on Plank (M7 W3 known \
    difference); and on the pickup that follows, Paper sends remove_entities before the \
    collector's set_equipment, Plank after it (not deliberate, see WHY_PICKUP_ORDER)";
/// Item entities do not merge.
const WHY_NO_MERGE: &str = "Paper merges two item entities of the same stack lying together \
    (remove_entities of one, the other's count in set_entity_data, one pickup of 2); Plank's \
    simplified item entities never merge (D26, known difference \"Item entity physics\")";
/// A `potion_contents` hash.
const WHY_HASH_POTION: &str = "Paper resends the cursor and the slot: the plank-items hash of \
    potion_contents with custom_color and custom_effects differs from vanilla's (a potion id \
    alone hashes right). The resend heals the client (D18, the documented self-healing \
    resend); Plank compares with the same hasher and sends nothing. Left for the lead \
    (plank-items hash of custom effects; open item O1 for the client's own hashes)";
/// A `fireworks` hash.
const WHY_HASH_FIREWORKS: &str = "Paper resends the cursor and the slot: the plank-items hash \
    of fireworks differs from vanilla's. Self-healing resend (D18); left for the lead \
    (plank-items hash of fireworks; open item O1)";
/// A spear dropped and picked up again.
const WHY_SPEAR_SEEN: &str = "Equipped item attributes (WHY_ATTRIBUTES; where Paper's \
    update_attributes falls among the item's packets depends on the tick, so both sides are \
    pinned by content) and the pickup order of WHY_PICKUP_ORDER";
/// Attributes on pairing.
const WHY_ATTRIBUTES_TWICE: &str = "Paper sends a joining player's update_attributes to the \
    players already online twice; Plank once. Not deliberate: left for the lead (pairing)";

/// Paper and Plank differences of [`inventory_differential`].
const KNOWN_ITEMS: &[Known] = &[
    JOIN_MESSAGE,
    Known {
        label: "two Q drops (merging) @Alpha",
        paper: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | add_entity E2 type 72 at (0.50, -58.68, 0.50) | entity_data E2 [8=1 stone] | entity_data E1 [8=1 stone] | entity_data E2 [8=1 stone] | remove [E2] | entity_data E1 [8=2 stone] | take E1 by Alpha amount 2 | slot w0 s77 #36 20 stone | remove [E1]",
        ),
        plank: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | add_entity E2 type 72 at (0.50, -58.68, 0.50) | entity_data E2 [8=1 stone] | entity_data E1 [8=1 stone] | entity_data E2 [8=1 stone] | take E1 by Alpha amount 1 | take E2 by Alpha amount 1 | slot w0 s77 #36 20 stone | remove [E1] | remove [E2]",
        ),
        why: WHY_NO_MERGE,
    },
    Known {
        label: "two Q drops (merging) @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | equipment Alpha [0=19 stone] | swing Alpha hand 0 kind 1 duration 6 | add_entity E2 type 72 at (0.50, -58.68, 0.50) | entity_data E2 [8=1 stone] | equipment Alpha [0=18 stone] | entity_data E1 [8=1 stone] | entity_data E2 [8=1 stone] | remove [E2] | entity_data E1 [8=2 stone] | take E1 by Alpha amount 2 | remove [E1] | equipment Alpha [0=20 stone]",
        ),
        plank: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | equipment Alpha [0=19 stone] | swing Alpha hand 0 kind 1 duration 6 | add_entity E2 type 72 at (0.50, -58.68, 0.50) | entity_data E2 [8=1 stone] | equipment Alpha [0=18 stone] | entity_data E1 [8=1 stone] | entity_data E2 [8=1 stone] | take E1 by Alpha amount 1 | take E2 by Alpha amount 1 | equipment Alpha [0=20 stone] | remove [E1] | remove [E2]",
        ),
        why: WHY_NO_MERGE,
    },
    Known {
        label: "hash potion_contents custom: pick up @Alpha",
        paper: Expect::Is(
            "cursor 1 potion {potion_contents=PotionContents(PotionContents { potion: None, custom_color: Some(255), custom_effects: [MobEffectInstance { effect: speed, details: EffectDetails { amplifier: 1, duration: 200, ambient: false, show_particles: true, show_icon: true, hidden_effect: None } }], custom_name: None })}",
        ),
        plank: Expect::Is("-"),
        why: WHY_HASH_POTION,
    },
    Known {
        label: "hash potion_contents custom: put back @Alpha",
        paper: Expect::Is(
            "slot w0 s92 #36 1 potion {potion_contents=PotionContents(PotionContents { potion: None, custom_color: Some(255), custom_effects: [MobEffectInstance { effect: speed, details: EffectDetails { amplifier: 1, duration: 200, ambient: false, show_particles: true, show_icon: true, hidden_effect: None } }], custom_name: None })}",
        ),
        plank: Expect::Is("-"),
        why: WHY_HASH_POTION,
    },
    Known {
        label: "hash fireworks: pick up @Alpha",
        paper: Expect::Is(
            "cursor 1 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}",
        ),
        plank: Expect::Is("-"),
        why: WHY_HASH_FIREWORKS,
    },
    Known {
        label: "hash fireworks: put back @Alpha",
        paper: Expect::Is(
            "slot w0 s108 #36 1 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}",
        ),
        plank: Expect::Is("-"),
        why: WHY_HASH_FIREWORKS,
    },
    Known {
        label: "hash can_break: pick up @Alpha",
        paper: Expect::Is("attributes Alpha 5=4 []"),
        plank: Expect::Is("-"),
        why: WHY_ATTRIBUTES,
    },
    Known {
        label: "hash can_break: pick up @Bravo",
        paper: Expect::Is("equipment Alpha [0=-] | attributes Alpha 5=4 []"),
        plank: Expect::Is("equipment Alpha [0=-]"),
        why: WHY_ATTRIBUTES,
    },
    Known {
        label: "hash can_break: put back @Alpha",
        paper: Expect::Is(
            "attributes Alpha 5=4 [minecraft:base_attack_speed -2.799999952316284 op 0]",
        ),
        plank: Expect::Is("-"),
        why: WHY_ATTRIBUTES,
    },
    Known {
        label: "hash can_break: put back @Bravo",
        paper: Expect::Is(
            "equipment Alpha [0=1 wooden_pickaxe {can_break=AdventurePredicate(AdventurePredicate { predicates: [BlockPredicate { blocks: Some(Direct([stone])), state: None, nbt: None, components: [] }] })}] | attributes Alpha 5=4 [minecraft:base_attack_speed -2.799999952316284 op 0]",
        ),
        plank: Expect::Is(
            "equipment Alpha [0=1 wooden_pickaxe {can_break=AdventurePredicate(AdventurePredicate { predicates: [BlockPredicate { blocks: Some(Direct([stone])), state: None, nbt: None, components: [] }] })}]",
        ),
        why: WHY_ATTRIBUTES,
    },
    Known {
        label: "Q drop a spear @Alpha",
        paper: Expect::Has("attributes Alpha 5=4 [minecraft:base_attack_speed"),
        plank: Expect::Lacks("attributes"),
        why: WHY_ATTRIBUTES,
    },
    Known {
        label: "Q drop a spear @Bravo",
        paper: Expect::Has("attributes Alpha 5=4 [minecraft:base_attack_speed"),
        plank: Expect::Has(
            "take E1 by Alpha amount 1 | equipment Alpha [0=1 wooden_spear] | remove [E1]",
        ),
        why: WHY_SPEAR_SEEN,
    },
    Known {
        label: "quick move 11 (helmet to armor) @Alpha",
        paper: Expect::Is(
            "sound 73 source 7 at (4, -480, 4) volume 1 | slot w0 s12 #5 1 leather_helmet | slot w0 s13 #11 - | attributes Alpha 1=0 [minecraft:armor.helmet 1 op 0] 2=0 [minecraft:armor.helmet 0 op 0]",
        ),
        plank: Expect::Is(
            "slot w0 s12 #5 1 leather_helmet | slot w0 s13 #11 - | sound 73 source 7 at (4, -480, 4) volume 1",
        ),
        why: WHY_EQUIP,
    },
    Known {
        label: "quick move 11 (helmet to armor) @Bravo",
        paper: Expect::Is(
            "sound 73 source 7 at (4, -480, 4) volume 1 | equipment Alpha [5=1 leather_helmet] | attributes Alpha 1=0 [minecraft:armor.helmet 1 op 0] 2=0 [minecraft:armor.helmet 0 op 0]",
        ),
        plank: Expect::Is(
            "equipment Alpha [5=1 leather_helmet] | sound 73 source 7 at (4, -480, 4) volume 1",
        ),
        why: WHY_EQUIP,
    },
    Known {
        label: "take helmet from 5 @Alpha",
        paper: Expect::Is(
            "slot w0 s14 #5 - | slot w0 s15 #0 - | slot w0 s16 #5 - | cursor 1 leather_helmet | attributes Alpha 1=0 [] 2=0 []",
        ),
        plank: Expect::Is(
            "slot w0 s14 #5 - | slot w0 s15 #0 - | slot w0 s16 #5 - | cursor 1 leather_helmet",
        ),
        why: WHY_ATTRIBUTES,
    },
    Known {
        label: "take helmet from 5 @Bravo",
        paper: Expect::Is("equipment Alpha [5=-] | attributes Alpha 1=0 [] 2=0 []"),
        plank: Expect::Is("equipment Alpha [5=-]"),
        why: WHY_ATTRIBUTES,
    },
    Known {
        label: "put helmet on 5 @Alpha",
        paper: Expect::Is(
            "sound 73 source 7 at (4, -480, 4) volume 1 | slot w0 s17 #5 1 leather_helmet | slot w0 s18 #0 - | slot w0 s19 #5 1 leather_helmet | attributes Alpha 1=0 [minecraft:armor.helmet 1 op 0] 2=0 [minecraft:armor.helmet 0 op 0]",
        ),
        plank: Expect::Is(
            "slot w0 s17 #5 1 leather_helmet | slot w0 s18 #0 - | slot w0 s19 #5 1 leather_helmet | sound 73 source 7 at (4, -480, 4) volume 1",
        ),
        why: WHY_EQUIP,
    },
    Known {
        label: "put helmet on 5 @Bravo",
        paper: Expect::Is(
            "sound 73 source 7 at (4, -480, 4) volume 1 | equipment Alpha [5=1 leather_helmet] | attributes Alpha 1=0 [minecraft:armor.helmet 1 op 0] 2=0 [minecraft:armor.helmet 0 op 0]",
        ),
        plank: Expect::Is(
            "equipment Alpha [5=1 leather_helmet] | sound 73 source 7 at (4, -480, 4) volume 1",
        ),
        why: WHY_EQUIP,
    },
    Known {
        label: "quick move 14 (shield to off-hand) @Alpha",
        paper: Expect::Is(
            "sound 70 source 7 at (4, -480, 4) volume 1 | slot w0 s20 #14 - | slot w0 s21 #45 1 shield",
        ),
        plank: Expect::Is(
            "slot w0 s20 #14 - | slot w0 s21 #45 1 shield | sound 70 source 7 at (4, -480, 4) volume 1",
        ),
        why: WHY_EQUIP_SOUND,
    },
    Known {
        label: "quick move 14 (shield to off-hand) @Bravo",
        paper: Expect::Is(
            "sound 70 source 7 at (4, -480, 4) volume 1 | equipment Alpha [1=1 shield]",
        ),
        plank: Expect::Is(
            "equipment Alpha [1=1 shield] | sound 70 source 7 at (4, -480, 4) volume 1",
        ),
        why: WHY_EQUIP_SOUND,
    },
    Known {
        label: "throw one from 20 @Alpha",
        paper: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | slot w0 s37 #20 63 stone | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | slot w0 s38 #36 2 stone | remove [E1]",
        ),
        plank: Expect::Is(
            "slot w0 s37 #20 63 stone | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | slot w0 s38 #36 2 stone | remove [E1]",
        ),
        why: WHY_DROP_ORDER,
    },
    Known {
        label: "throw one from 20 @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | remove [E1] | equipment Alpha [0=2 stone]",
        ),
        plank: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | equipment Alpha [0=2 stone] | remove [E1]",
        ),
        why: WHY_MENU_DROP_SEEN,
    },
    Known {
        label: "throw all from 20 @Alpha",
        paper: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=63 stone] | slot w0 s39 #20 - | entity_data E1 [8=63 stone] | take E1 by Alpha amount 63 | slot w0 s40 #13 20 stone | slot w0 s41 #36 64 stone | remove [E1]",
        ),
        plank: Expect::Is(
            "slot w0 s39 #20 - | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=63 stone] | entity_data E1 [8=63 stone] | take E1 by Alpha amount 63 | slot w0 s40 #13 20 stone | slot w0 s41 #36 64 stone | remove [E1]",
        ),
        why: WHY_DROP_ORDER,
    },
    Known {
        label: "throw all from 20 @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=63 stone] | entity_data E1 [8=63 stone] | take E1 by Alpha amount 63 | remove [E1] | equipment Alpha [0=64 stone]",
        ),
        plank: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=63 stone] | entity_data E1 [8=63 stone] | take E1 by Alpha amount 63 | equipment Alpha [0=64 stone] | remove [E1]",
        ),
        why: WHY_MENU_DROP_SEEN,
    },
    Known {
        label: "drop one outside @Alpha",
        paper: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | cursor 19 stone | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | slot w0 s43 #38 1 stone | remove [E1]",
        ),
        plank: Expect::Is(
            "cursor 19 stone | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | slot w0 s43 #38 1 stone | remove [E1]",
        ),
        why: WHY_DROP_ORDER,
    },
    Known {
        label: "drop one outside @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | remove [E1]",
        ),
        plank: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | remove [E1]",
        ),
        why: WHY_NO_SWING,
    },
    Known {
        label: "drop all outside @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=19 stone] | entity_data E1 [8=19 stone] | take E1 by Alpha amount 19 | remove [E1]",
        ),
        plank: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=19 stone] | entity_data E1 [8=19 stone] | take E1 by Alpha amount 19 | remove [E1]",
        ),
        why: WHY_NO_SWING,
    },
    Known {
        label: "Q drop @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | equipment Alpha [0=63 stone] | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | remove [E1] | equipment Alpha [0=64 stone]",
        ),
        plank: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 stone] | equipment Alpha [0=63 stone] | entity_data E1 [8=1 stone] | take E1 by Alpha amount 1 | equipment Alpha [0=64 stone] | remove [E1]",
        ),
        why: WHY_PICKUP_ORDER,
    },
    Known {
        label: "Ctrl+Q drop @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=64 stone] | equipment Alpha [0=-] | entity_data E1 [8=64 stone] | take E1 by Alpha amount 64 | remove [E1] | equipment Alpha [0=20 stone]",
        ),
        plank: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=64 stone] | equipment Alpha [0=-] | entity_data E1 [8=64 stone] | take E1 by Alpha amount 64 | equipment Alpha [0=20 stone] | remove [E1]",
        ),
        why: WHY_PICKUP_ORDER,
    },
    Known {
        label: "Bravo rejoins @Alpha",
        paper: Expect::Is(
            "chat multiplayer.player.joined[Bravo] | attributes Bravo 13=3 [] 26=0.10000000149011612 [] 8=4.5 [] | attributes Bravo 13=3 [] 26=0.10000000149011612 [] 8=4.5 []",
        ),
        plank: Expect::Is(
            "chat multiplayer.player.joined[Bravo] | attributes Bravo 13=3 [] 26=0.10000000149011612 [] 8=4.5 []",
        ),
        why: WHY_ATTRIBUTES_TWICE,
    },
];

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn inventory_differential() {
    log_to_stdout();
    let (paper, plank) = on_both(|server| runtime().block_on(window0_report(server)));
    assert_rows("inventory_differential", &rows(&paper, &plank), KNOWN_ITEMS);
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
    r#"setblock 2 -60 3 minecraft:chest[facing=north]{Items:[{Slot:0b,id:"minecraft:oak_log",count:7},{Slot:13b,id:"minecraft:diamond_sword",count:1,components:{"minecraft:damage":3}}]}"#,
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

/// Closes whatever `who` has open, recording nothing (after the pinned menus Plank lacks).
async fn close_quietly(s: &mut Script<'_>, who: &str) -> Result<()> {
    if let Some(window) = s.view(who)?.open {
        s.session(who)?.close(window).await?;
    }
    s.settle().await
}

/// A blind click in the menu `who` has open.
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
    step!(s, label, who, |p| p
        .click(&blind(window, slot, button, input)));
    Ok(())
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
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BARREL,
            direction::UP,
            [0.5, 1.0, 0.5],
        )
        .await?;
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
    // Player hotbar 2 (the shulker box item) is menu slot 29 in a 3-row menu.
    click(
        s,
        "shulker: take the shulker box item",
        "Alpha",
        29,
        0,
        ClickType::Pickup,
    )
    .await?;
    click(
        s,
        "shulker: try to put it in 1",
        "Alpha",
        1,
        0,
        ClickType::Pickup,
    )
    .await?;
    click(s, "shulker: put it back", "Alpha", 29, 0, ClickType::Pickup).await?;
    click(
        s,
        "shulker: quick move the shulker box item",
        "Alpha",
        29,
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
    close(s, "close dispenser", "Alpha").await?;
    open(s, "open dropper", "Alpha", DROPPER).await?;
    close(s, "close dropper", "Alpha").await?;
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
    open(s, "two viewers: Alpha opens", "Alpha", CHEST).await?;
    open(s, "two viewers: Bravo opens", "Bravo", CHEST).await?;
    click(
        s,
        "two viewers: Bravo takes 0",
        "Bravo",
        0,
        0,
        ClickType::Pickup,
    )
    .await?;
    click(
        s,
        "two viewers: Bravo puts it in 1",
        "Bravo",
        1,
        0,
        ClickType::Pickup,
    )
    .await?;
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

    // ---- Menus Plank does not open (pinned) --------------------------------------------
    // Last: Paper's menu counter moves on where Plank's does not, which shifts every later
    // window id. First with an empty hand, then holding a block, which Plank places on top
    // (the use falls through to the item: M7 W4 known difference).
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
    open(s, "furnace", "Alpha", FURNACE).await?;
    close_quietly(s, "Alpha").await?;
    for (label, pos) in [
        ("stonecutter", STONECUTTER),
        ("smithing table", SMITHING),
        ("loom", LOOM),
    ] {
        open(s, label, "Alpha", pos).await?;
        close_quietly(s, "Alpha").await?;
    }
    s.quietly("give Alpha minecraft:oak_planks 1").await?;
    open(s, "furnace with a block in hand", "Alpha", FURNACE).await?;
    close_quietly(s, "Alpha").await?;
    Ok(())
}

async fn containers_report(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha", "Bravo"], Options::default()).unwrap();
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

/// Window 0 after `/clear`.
const WHY_CLEAR_STATE: &str = "Window 0's state id is one ahead on Paper: its /clear also \
    resent the (empty) crafting result slot, Plank's does not (not deliberate, see \
    WHY_CLEAR_RESULT in differential_recipes.rs)";
/// The locked-container message.
const WHY_LOCK_MESSAGE: &str = "Paper shows container.isLocked with set_action_bar_text; \
    Plank sends it as a system_chat overlay (same place on screen, another packet). Not \
    deliberate: left for the lead (container locks)";
/// Loot-table containers (D23).
const WHY_LOOT: &str = "A container with a pending loot table cannot be opened on Plank \
    (D23, known difference \"Loot-table containers\"): Paper rolls the loot and opens it";
/// Menus M7 does not open (D22).
const WHY_NO_MENU: &str = "Furnaces and the should-tier stonecutter, smithing table and \
    loom have no menu on Plank (D22; M7 W4-N known difference): Paper opens them and the \
    viewers see the swings of a successful use";
/// The use falls through to the held item.
const WHY_FALL_THROUGH: &str = "Menu blocks outside M7 do not consume the use on Plank, so \
    the held block is placed on top (M7 W4 known difference); Paper opens the furnace";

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

/// Paper and Plank differences of [`containers_differential`].
const KNOWN_CONTAINERS: &[Known] = &[
    JOIN_MESSAGE,
    Known {
        label: "open chest with a spear in hand @Alpha",
        paper: Expect::Has("| slot w0 s33 #45 - |"),
        plank: Expect::Has("| slot w0 s32 #45 - |"),
        why: WHY_CLEAR_STATE,
    },
    Known {
        label: "locked chest @Alpha",
        paper: Expect::Is(
            "actionbar container.isLocked[container.chest] | sound 348 source 4 at (-20, -476, 12) volume 1 | block (-3, -60, 1) 5562 | block (-3, -59, 1) 0 | ack 13",
        ),
        plank: Expect::Is(
            "overlay container.isLocked[container.chest] | sound 348 source 4 at (-20, -476, 12) volume 1 | block (-3, -60, 1) 5562 | block (-3, -59, 1) 0 | ack 13",
        ),
        why: WHY_LOCK_MESSAGE,
    },
    Known {
        label: "crossload Paper-saved join @Alpha",
        paper: Expect::Is(
            r#"held 3 | content w0 s1 n46 [5=1 leather_helmet {dyed_color=Int(255)}, 36=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 37=13 oak_log, 38=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 39=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 40=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 41=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 42=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}, 45=1 shield] carried - | slot w0 s2 #45 1 shield | content w0 s3 n46 [5=1 leather_helmet {dyed_color=Int(255)}, 36=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 37=13 oak_log, 38=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 39=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 40=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 41=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 42=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}, 45=1 shield] carried - | slot w0 s4 #45 1 shield | attributes Alpha 13=3 [] 1=0 [] 26=0.10000000149011612 [] 2=0 [] 5=4 [] 8=4.5 [] | attributes Alpha 1=0 [minecraft:armor.helmet 1 op 0] 2=0 [minecraft:armor.helmet 0 op 0]"#,
        ),
        plank: Expect::Is(
            r#"held 3 | content w0 s1 n46 [5=1 leather_helmet {dyed_color=Int(255)}, 36=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 37=13 oak_log, 38=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 39=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 40=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 41=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 42=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}, 45=1 shield] carried - | slot w0 s2 #45 1 shield | content w0 s3 n46 [5=1 leather_helmet {dyed_color=Int(255)}, 36=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 37=13 oak_log, 38=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 39=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 40=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 41=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 42=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}, 45=1 shield] carried - | slot w0 s4 #45 1 shield | attributes Alpha 13=3 [] 26=0.10000000149011612 [] 8=4.5 []"#,
        ),
        why: WHY_ATTRIBUTES,
    },
    Known {
        label: "crossload Plank-saved join @Alpha",
        paper: Expect::Is(
            r#"held 5 | content w0 s1 n46 [5=1 leather_helmet {dyed_color=Int(255)}, 36=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 38=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 39=1 shield, 40=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 41=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 42=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}, 45=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}] carried - | slot w0 s2 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | content w0 s3 n46 [5=1 leather_helmet {dyed_color=Int(255)}, 36=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 38=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 39=1 shield, 40=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 41=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 42=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}, 45=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}] carried - | slot w0 s4 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | attributes Alpha 13=3 [] 1=0 [] 26=0.10000000149011612 [] 2=0 [] 5=4 [] 8=4.5 [] | attributes Alpha 1=0 [minecraft:armor.helmet 1 op 0] 2=0 [minecraft:armor.helmet 0 op 0]"#,
        ),
        plank: Expect::Is(
            r#"held 5 | content w0 s1 n46 [5=1 leather_helmet {dyed_color=Int(255)}, 36=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 38=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 39=1 shield, 40=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 41=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 42=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}, 45=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}] carried - | slot w0 s2 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | content w0 s3 n46 [5=1 leather_helmet {dyed_color=Int(255)}, 36=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 38=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 39=1 shield, 40=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 41=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 42=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}, 45=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}] carried - | slot w0 s4 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | attributes Alpha 13=3 [] 26=0.10000000149011612 [] 8=4.5 []"#,
        ),
        why: WHY_ATTRIBUTES,
    },
    Known {
        label: "loot table chest @Alpha",
        paper: Expect::Has(r#"key: "container.chest""#),
        plank: Expect::Lacks("open_screen"),
        why: WHY_LOOT,
    },
    Known {
        label: "loot table chest @Bravo",
        paper: Expect::Has("block_event (3, -60, -1) 1 1"),
        plank: Expect::Lacks("block_event"),
        why: WHY_LOOT,
    },
    Known {
        label: "furnace @Alpha",
        paper: Expect::Has(r#"key: "container.furnace""#),
        plank: Expect::Lacks("open_screen"),
        why: WHY_NO_MENU,
    },
    Known {
        label: "furnace @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | swing Alpha hand 0 kind 1 duration 6",
        ),
        plank: Expect::Is("-"),
        why: WHY_NO_MENU,
    },
    Known {
        label: "stonecutter @Alpha",
        paper: Expect::Has(r#"key: "container.stonecutter""#),
        plank: Expect::Lacks("open_screen"),
        why: WHY_NO_MENU,
    },
    Known {
        label: "stonecutter @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | swing Alpha hand 0 kind 1 duration 6",
        ),
        plank: Expect::Is("-"),
        why: WHY_NO_MENU,
    },
    Known {
        label: "smithing table @Alpha",
        paper: Expect::Has(r#"key: "container.upgrade""#),
        plank: Expect::Lacks("open_screen"),
        why: WHY_NO_MENU,
    },
    Known {
        label: "smithing table @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | swing Alpha hand 0 kind 1 duration 6",
        ),
        plank: Expect::Is("-"),
        why: WHY_NO_MENU,
    },
    Known {
        label: "loom @Alpha",
        paper: Expect::Has(r#"key: "container.loom""#),
        plank: Expect::Lacks("open_screen"),
        why: WHY_NO_MENU,
    },
    Known {
        label: "loom @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | swing Alpha hand 0 kind 1 duration 6",
        ),
        plank: Expect::Is("-"),
        why: WHY_NO_MENU,
    },
    Known {
        label: "furnace with a block in hand @Alpha",
        paper: Expect::Has(r#"key: "container.furnace""#),
        plank: Expect::Has("block (-3, -59, -1) 15"),
        why: WHY_FALL_THROUGH,
    },
    Known {
        label: "furnace with a block in hand @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | swing Alpha hand 0 kind 1 duration 6",
        ),
        plank: Expect::Has("block (-3, -59, -1) 15"),
        why: WHY_FALL_THROUGH,
    },
    Known {
        label: "chest: throw one log @Alpha",
        paper: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 oak_log] | slot w1 s11 #55 11 oak_log | entity_data E1 [8=1 oak_log] | take E1 by Alpha amount 1 | slot w1 s12 #55 12 oak_log | remove [E1]",
        ),
        plank: Expect::Is(
            "slot w1 s11 #55 11 oak_log | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 oak_log] | entity_data E1 [8=1 oak_log] | take E1 by Alpha amount 1 | slot w1 s12 #55 12 oak_log | remove [E1]",
        ),
        why: WHY_DROP_ORDER,
    },
    Known {
        label: "chest: throw one log @Bravo",
        paper: Expect::Is(
            "swing Alpha hand 0 kind 1 duration 6 | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 oak_log] | entity_data E1 [8=1 oak_log] | take E1 by Alpha amount 1 | remove [E1]",
        ),
        plank: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 oak_log] | entity_data E1 [8=1 oak_log] | take E1 by Alpha amount 1 | remove [E1]",
        ),
        why: WHY_NO_SWING,
    },
    Known {
        label: "crossload Paper-saved open chest Y @Alpha",
        paper: Expect::Is(
            r#"sound 349 source 4 at (-12, -476, -12) volume 0.5 | open_screen w2 type 2 TextComponent { content: Translatable { key: "container.chest", args: [], fallback: None } } | content w2 s1 n63 [0=<raw 010101000f010102090000000101040800067b613a31627d>, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s6 #45 1 shield | block (-2, -60, -2) 5544 | block (-2, -59, -2) 0 | block_event (-2, -60, -2) 1 1 block 245 | ack 2"#,
        ),
        plank: Expect::Is(
            r#"sound 349 source 4 at (-12, -476, -12) volume 0.5 | open_screen w2 type 2 TextComponent { content: Translatable { key: "container.chest", args: [], fallback: None } } | content w2 s1 n63 [0=1 stone, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s6 #45 1 shield | block (-2, -60, -2) 5544 | block (-2, -59, -2) 0 | block_event (-2, -60, -2) 1 1 block 245 | ack 2"#,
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
            r#"sound 588 source 4 at (20, -476, -12) volume 0.5 | open_screen w3 type 2 TextComponent { content: Translatable { key: "container.enderchest", args: [], fallback: None } } | content w3 s1 n63 [0=<raw 010101000f010102090000000101040800067b613a31627d>, 1=4 dirt, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s7 #45 1 shield | block (2, -60, -2) 11318 | block (2, -59, -2) 0 | block_event (2, -60, -2) 1 1 block 451 | ack 3"#,
        ),
        plank: Expect::Is(
            r#"sound 588 source 4 at (20, -476, -12) volume 0.5 | open_screen w3 type 2 TextComponent { content: Translatable { key: "container.enderchest", args: [], fallback: None } } | content w3 s1 n63 [0=1 stone, 1=4 dirt, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 55=13 oak_log, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })}, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s9 #45 1 shield | block (2, -60, -2) 11318 | block (2, -59, -2) 0 | block_event (2, -60, -2) 1 1 block 451 | ack 3"#,
        ),
        why: WHY_LOCKED_AFTER_REFUSAL,
    },
    Known {
        label: "crossload Plank-saved open chest Y @Alpha",
        paper: Expect::Is(
            r#"sound 349 source 4 at (-12, -476, -12) volume 0.5 | open_screen w2 type 2 TextComponent { content: Translatable { key: "container.chest", args: [], fallback: None } } | content w2 s1 n63 [0=<raw 010101000f010102090000000101040800067b613a31627d>, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 shield, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s6 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | block (-2, -60, -2) 5544 | block (-2, -59, -2) 0 | block_event (-2, -60, -2) 1 1 block 245 | ack 2"#,
        ),
        plank: Expect::Is(
            r#"sound 349 source 4 at (-12, -476, -12) volume 0.5 | open_screen w2 type 2 TextComponent { content: Translatable { key: "container.chest", args: [], fallback: None } } | content w2 s1 n63 [0=1 stone, 1=2 stone, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 shield, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s6 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | block (-2, -60, -2) 5544 | block (-2, -59, -2) 0 | block_event (-2, -60, -2) 1 1 block 245 | ack 2"#,
        ),
        why: WHY_LOCKED_BARE,
    },
    Known {
        label: "crossload Plank-saved open ender chest @Alpha",
        paper: Expect::Is(
            r#"sound 588 source 4 at (20, -476, -12) volume 0.5 | open_screen w3 type 2 TextComponent { content: Translatable { key: "container.enderchest", args: [], fallback: None } } | content w3 s1 n63 [0=<raw 010101000f010102090000000101040800067b613a31627d>, 1=4 dirt, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 shield, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s7 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | block (2, -60, -2) 11318 | block (2, -59, -2) 0 | block_event (2, -60, -2) 1 1 block 451 | ack 3"#,
        ),
        plank: Expect::Is(
            r#"sound 588 source 4 at (20, -476, -12) volume 0.5 | open_screen w3 type 2 TextComponent { content: Translatable { key: "container.enderchest", args: [], fallback: None } } | content w3 s1 n63 [0=1 stone, 1=4 dirt, 54=1 diamond_sword {damage=Int(9), enchantments=Enchantments(Enchantments { levels: {sharpness: 2} })}, 56=3 stone {custom_name=Text(Component(TextComponent { content: Text("Red"), style: Style { color: Some(Named(Red)), shadow_color: None, bold: Some(true), italic: None, underlined: None, strikethrough: None, obfuscated: None, click_event: None, hover_event: None, insertion: None, font: None } }))}, 57=1 shield, 58=1 written_book {written_book_content=WrittenBook(WrittenBookContent { title: Filterable { raw: "T", filtered: None }, author: "A", generation: 0, pages: [Filterable { raw: Component(TextComponent { content: Text("p") }), filtered: None }], resolved: false })}, 59=2 firework_rocket {fireworks=Fireworks(Fireworks { flight_duration: 2, explosions: [FireworkExplosion { shape: Star, colors: [16711680], fade_colors: [], has_trail: false, has_twinkle: false }] })}, 60=1 stone {attribute_modifiers=AttributeModifiers([AttributeEntry { attribute: attack_damage, id: Identifier(plank:test), amount: 2.0, operation: AddValue, slot: Mainhand, display: Default }])}] carried - | slot w0 s7 #45 1 potion {potion_contents=PotionContents(PotionContents { potion: Some(swiftness), custom_color: None, custom_effects: [], custom_name: None })} | block (2, -60, -2) 11318 | block (2, -59, -2) 0 | block_event (2, -60, -2) 1 1 block 451 | ack 3"#,
        ),
        why: WHY_LOCKED_BARE,
    },
];

#[test]
#[ignore = "differential: needs Docker (two throwaway Papers)"]
fn containers_differential() {
    log_to_stdout();
    // Plank: the container script on a new world.
    let plank_containers = {
        let server = Server::plank_new().unwrap();
        server.prepare().unwrap();
        runtime().block_on(containers_report(&server))
    };
    // Paper: the container script, then phase A of the cross-load on the same server.
    let (paper_containers, paper_saved, world_p) = {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::paper(&dir.path().join("new")).unwrap();
        server.prepare().unwrap();
        let (containers, saved) = runtime().block_on(async {
            let mut s = Script::new(&server, &["Alpha", "Bravo"], Options::default()).unwrap();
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
            let mut s = Script::new(&server, &["Alpha"], Options::default()).unwrap();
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
            let mut s = Script::new(&server, &["Alpha"], Options::default()).unwrap();
            run_script(&mut s, "crossload C", async |s| {
                crossload_paper_reads(s).await
            })
            .await;
            s.finish().await.unwrap()
        })
    };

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
fn locked_stack_setup_names_the_same_stack() {
    let setup = crossload_setup();
    assert!(setup.iter().any(|c| c.ends_with(LOCKED_STACK)));
    let chest = setup.iter().find(|c| c.starts_with("setblock -2")).unwrap();
    assert!(chest.contains(r#""minecraft:can_break":{blocks:"minecraft:dirt",predicates:{"minecraft:custom_data":{a:1b}}}"#));
}
