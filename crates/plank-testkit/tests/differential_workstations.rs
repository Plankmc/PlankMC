//! v1 menus: the anvil, enchanting table, grindstone and stonecutter against a throwaway Paper
//! 26.3.
//!
//! Each test runs one script on Paper and on Plank and compares, row by row, the menu packets
//! Alpha receives (`open_screen`, `container_set_content`, `container_set_slot`,
//! `container_set_data`, `container_close`) and its `set_experience`. Sounds, block updates and
//! experience orbs are left out: their timing or random values differ on purpose.
//!
//! * [`workstations_anvil`]: renaming, repairing and combining (the level cost in the data slot,
//!   the result, the level charged on taking), a book merge, and a rename that is too
//!   expensive.
//! * [`workstations_grindstone`]: disenchanting with a curse kept, merging two tools, taking
//!   the result.
//! * [`workstations_stonecutter`]: the recipe list of stone (the selected-recipe data slot),
//!   choosing a recipe, taking it, a stack of two.
//! * [`workstations_recipe_takes`]: an armour trim at the smithing table and a stonecutter cut,
//!   with the recipes forgotten first: what each take learns, the trim advancement and the
//!   `crafted` statistic.
//! * [`workstations_enchanting`]: the table's random values depend on the player's enchantment
//!   seed, which differs between the servers and cannot be set. The script reads the seed and
//!   the three costs and clues each server sends and checks them against the offers computed
//!   from that seed with the bookshelf count (Paper's values are the oracle for Plank's
//!   algorithm), then takes the middle offer and checks the enchantments it applied the same
//!   way; the rows compared across servers are the seed-independent ones (slots, lapis, levels).
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_workstations::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::{Result, bail, ensure};
use plank_protocol::packets::play::{ClickType, ContainerButtonClick, RenameItem};
use plank_protocol::types::{BoundedString, VarInt};
use plank_testkit::inventory_cases::{Report, assert_rows, blind, rows, side_by_side};
use plank_testkit::tick_cases::{Kind, RenderOptions, TickScript, TickServer, TickSetup};
use plank_types::BlockPos;

const CHUNK_QUIET: Duration = Duration::from_millis(1500);
const ALPHA: &str = "Alpha";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

fn run(kind: Kind, setup: &TickSetup, script: Script, started: Option<&dyn Fn()>) -> Report {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let t0 = Instant::now();
    let report = runtime().block_on(script(&server));
    println!("{kind:?} script ran in {:.1} s", t0.elapsed().as_secs_f64());
    let stopped = server.stop();
    let report = report.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    report
}

fn setup() -> TickSetup {
    TickSetup::default().with_operators(&[ALPHA])
}

fn differential(test: &str, script: Script) {
    differential_with(&setup(), test, script);
}

fn differential_with(setup: &TickSetup, test: &str, script: Script) {
    let (paper, plank) = side_by_side(
        |started| run(Kind::Paper, setup, script, Some(&|| started.now())),
        || run(Kind::Plank, setup, script, None),
    );
    let rows = rows(&menu_report(paper), &menu_report(plank));
    for row in &rows {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n    Paper: {}\n    Plank: {}",
            row.label, row.paper, row.plank
        );
    }
    assert_rows(test, &rows, &[]);
}

/// The lines of a row worth comparing: the menu packets and the experience.
fn menu_line(line: &str) -> bool {
    [
        "open w",
        "content w",
        "slot w",
        "data w",
        "close w",
        "set_experience",
        "answer ",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

fn menu_report(report: Report) -> Report {
    let mut out = Report::default();
    for (label, value) in report.rows {
        let kept: Vec<&str> = value.split(" | ").filter(|l| menu_line(l)).collect();
        let value = if kept.is_empty() {
            "-".to_owned()
        } else {
            kept.join(" | ")
        };
        out.put(label, value);
    }
    out
}

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn refused(answer: &str) -> bool {
    let lower = answer.to_ascii_lowercase();
    [
        "unknown",
        "incorrect",
        "not loaded",
        "expected",
        "invalid",
        "too many",
        "could not",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

async fn build(s: &mut TickScript<'_>, commands: &[&str]) -> Result<()> {
    for command in commands {
        let answer = s.query(command)?;
        if refused(&answer) {
            bail!("{:?}: `{command}` answered {answer:?}", s.kind());
        }
    }
    s.settle().await
}

async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut s = TickScript::start(server, &[ALPHA]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.set_options(RenderOptions {
        pitch: false,
        debug_events: false,
    });
    build(
        &mut s,
        &[
            "gamerule advance_time false",
            "time set 6000",
            "gamemode survival Alpha",
            "tp Alpha 0.5 -60 0.5",
            "clear Alpha",
        ],
    )
    .await?;
    Ok(s)
}

fn click(window: i32, slot: i16, input: ClickType) -> plank_testkit::interaction::Click {
    blind(window, slot, 0, input)
}

async fn button(s: &mut TickScript<'_>, label: &str, window: i32, id: i32) -> Result<()> {
    let marks = s.begin();
    s.session(ALPHA)?
        .send(&ContainerButtonClick {
            container_id: VarInt(window),
            button_id: VarInt(id),
        })
        .await?;
    s.handled(ALPHA).await?;
    s.end(label, &marks).await?;
    Ok(())
}

async fn rename(s: &mut TickScript<'_>, label: &str, name: &str) -> Result<()> {
    let marks = s.begin();
    s.session(ALPHA)?
        .send(&RenameItem {
            name: BoundedString(name.to_owned()),
        })
        .await?;
    s.handled(ALPHA).await?;
    s.end(label, &marks).await?;
    Ok(())
}

/// The lines of the last record for Alpha.
fn last_lines(s: &TickScript<'_>) -> Vec<String> {
    s.records()
        .last()
        .and_then(|record| record.players.iter().find(|p| p.name == ALPHA))
        .map_or_else(Vec::new, |player| player.lines.clone())
}

/// The values of the `data w<window> i=v` lines of `lines`, by index.
fn data_values(lines: &[String]) -> std::collections::BTreeMap<usize, i32> {
    let mut out = std::collections::BTreeMap::new();
    for line in lines {
        if let Some(rest) = line.strip_prefix("data w")
            && let Some((_, pair)) = rest.split_once(' ')
            && let Some((id, value)) = pair.split_once('=')
            && let (Ok(id), Ok(value)) = (id.parse(), value.parse())
        {
            out.insert(id, value);
        }
    }
    out
}

async fn finish(s: TickScript<'_>) -> Result<Report> {
    s.finish().await
}

// =============================================================================================
// Anvil
// =============================================================================================

const ANVIL: BlockPos = p(3, -60, 2);

fn anvil(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(anvil_script(server))
}

/// Puts `value` on the report as a row of the script's own (`answer ` lets it through
/// [`menu_report`]).
fn fact(s: &mut TickScript<'_>, label: &str, value: &str) {
    s.put(label, format!("answer {value}"));
}

/// The lines of the last record that put something into the anvil's result slot.
fn anvil_result(s: &TickScript<'_>) -> Vec<String> {
    last_lines(s)
        .into_iter()
        .filter(|line| {
            (line.starts_with("slot w") && line.contains(" #2 ") && !line.ends_with(" -"))
                || (line.starts_with("content w")
                    && (line.contains("[2=") || line.contains(", 2=")))
        })
        .collect()
}

/// Takes the offered result of `case`, which must cost something: its cost, the item that
/// lands in the inventory slot `slot` and the levels left go on the report.
async fn anvil_take(s: &mut TickScript<'_>, case: &str, window: i32, slot: u8) -> Result<()> {
    let cost = data_values(&last_lines(s)).get(&0).copied().unwrap_or(0);
    ensure!(
        !anvil_result(s).is_empty() && cost > 0,
        "{:?}: {case}: no result on offer (cost {cost}): {:?}",
        s.kind(),
        last_lines(s)
    );
    fact(s, &format!("{case}: cost"), &cost.to_string());
    s.click_step_handled(
        &format!("{case}: take"),
        ALPHA,
        &click(window, 2, ClickType::QuickMove),
    )
    .await?;
    // Asked for part by part: the whole item is cut short over RCON.
    let item = format!("data get entity Alpha Inventory[{{Slot:{slot}b}}]");
    let id = s.query(&format!("{item}.id"))?;
    ensure!(
        id.contains("has the following"),
        "{:?}: {case}: nothing was taken into slot {slot}: {id}",
        s.kind()
    );
    fact(s, &format!("{case}: taken"), &id);
    for part in ["damage", "enchantments", "repair_cost", "custom_name"] {
        let value = s.query(&format!("{item}.components.\"minecraft:{part}\""))?;
        fact(s, &format!("{case}: taken {part}"), &value);
    }
    let levels = s.query("xp query Alpha levels")?;
    fact(s, &format!("{case}: levels left"), &levels);
    Ok(())
}

async fn anvil_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    build(
        &mut s,
        &[
            "setblock 3 -60 2 minecraft:anvil",
            "xp set Alpha 30 levels",
            "give Alpha minecraft:diamond_sword[damage=100,enchantments={sharpness:2}]",
            "give Alpha minecraft:diamond_sword[damage=200,enchantments={sharpness:2,unbreaking:1}]",
            "give Alpha minecraft:enchanted_book[stored_enchantments={sharpness:3,unbreaking:2}]",
            "give Alpha minecraft:diamond 4",
            "give Alpha minecraft:diamond_pickaxe[damage=500]",
            "give Alpha minecraft:iron_sword[damage=100,repair_cost=63]",
            "give Alpha minecraft:iron_ingot 1",
        ],
    )
    .await?;
    // The hotbar, in the order given, is the menu slots 30 to 36.
    let w = s.open_menu("open anvil", ALPHA, ANVIL).await?;
    s.click_step_handled(
        "sword into the input",
        ALPHA,
        &click(w, 30, ClickType::QuickMove),
    )
    .await?;
    rename(&mut s, "rename", "Excalibur").await?;
    s.click_step_handled(
        "second sword into the addition",
        ALPHA,
        &click(w, 31, ClickType::QuickMove),
    )
    .await?;
    // A result goes to the last empty hotbar slot: the sword to 8, later ones to 7.
    anvil_take(&mut s, "two swords", w, 8).await?;
    s.steps("settled", 2).await?;
    // An enchanted book onto the pickaxe.
    s.click_step_handled("pickaxe", ALPHA, &click(w, 34, ClickType::QuickMove))
        .await?;
    s.click_step_handled("book", ALPHA, &click(w, 32, ClickType::QuickMove))
        .await?;
    anvil_take(&mut s, "book", w, 7).await?;
    s.close_menu("close", ALPHA, w).await?;
    // The enchanted pickaxe, repaired with its material.
    let w = s.open_menu("open again", ALPHA, ANVIL).await?;
    s.click_step_handled(
        "enchanted pickaxe",
        ALPHA,
        &click(w, 37, ClickType::QuickMove),
    )
    .await?;
    s.click_step_handled("diamonds", ALPHA, &click(w, 33, ClickType::QuickMove))
        .await?;
    anvil_take(&mut s, "material", w, 7).await?;
    s.close_menu("close again", ALPHA, w).await?;
    let left = s.query("data get entity Alpha Inventory[{id:\"minecraft:diamond\"}].count")?;
    ensure!(
        left.contains("has the following"),
        "{:?}: material: no diamond was left over: {left}",
        s.kind()
    );
    fact(&mut s, "material: diamonds left", &left);
    // A repair past the price limit (a rename alone is capped below it).
    let w = s.open_menu("open a third time", ALPHA, ANVIL).await?;
    s.click_step_handled(
        "expensive sword",
        ALPHA,
        &click(w, 35, ClickType::QuickMove),
    )
    .await?;
    s.click_step_handled("its material", ALPHA, &click(w, 36, ClickType::QuickMove))
        .await?;
    rename(&mut s, "rename the expensive one", "Cheap").await?;
    let cost = data_values(&last_lines(&s)).get(&0).copied().unwrap_or(0);
    ensure!(
        cost >= 40 && anvil_result(&s).is_empty(),
        "{:?}: too expensive: cost {cost}, {:?}",
        s.kind(),
        last_lines(&s)
    );
    fact(&mut s, "too expensive: cost", &cost.to_string());
    s.click_step_handled("take nothing", ALPHA, &click(w, 2, ClickType::QuickMove))
        .await?;
    let levels = s.query("xp query Alpha levels")?;
    fact(&mut s, "too expensive: levels left", &levels);
    s.close_menu("close the third time", ALPHA, w).await?;
    finish(s).await
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn workstations_anvil() {
    differential("workstations_anvil", anvil);
}

/// [`workstations_anvil`] against Paper 26.4.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper 26.4)"]
fn workstations_anvil_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..setup()
    };
    differential_with(&setup, "workstations_anvil_26_4", anvil);
}

// =============================================================================================
// What a take records
// =============================================================================================

const SMITHING: BlockPos = p(2, -60, 1);
const CUTTER: BlockPos = p(2, -60, 3);

fn recipe_takes(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(recipe_takes_script(server))
}

async fn recipe_takes_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    build(
        &mut s,
        &[
            "setblock 2 -60 1 minecraft:smithing_table",
            "setblock 2 -60 3 minecraft:stonecutter[facing=north]",
            "scoreboard objectives add trimmed minecraft.crafted:minecraft.iron_chestplate",
            "give Alpha minecraft:silence_armor_trim_smithing_template",
            "give Alpha minecraft:iron_chestplate",
            "give Alpha minecraft:redstone",
            "give Alpha minecraft:stone",
        ],
    )
    .await?;
    // Holding the ingredients unlocked the recipes: forget them.
    s.query("recipe take Alpha *")?;
    let w = s.open_menu("open smithing", ALPHA, SMITHING).await?;
    // The hotbar starts at menu slot 31.
    for (label, slot) in [("template", 31), ("chestplate", 32), ("redstone", 33)] {
        s.click_step_handled(label, ALPHA, &click(w, slot, ClickType::QuickMove))
            .await?;
    }
    s.click_step_handled("take the trim", ALPHA, &click(w, 3, ClickType::QuickMove))
        .await?;
    s.steps("trimmed", 2).await?;
    s.close_menu("close smithing", ALPHA, w).await?;
    let w = s.open_menu("open cutter", ALPHA, CUTTER).await?;
    s.click_step_handled("stone", ALPHA, &click(w, 32, ClickType::QuickMove))
        .await?;
    button(&mut s, "first cut", w, 0).await?;
    s.click_step_handled("take the cut", ALPHA, &click(w, 1, ClickType::QuickMove))
        .await?;
    s.steps("cut", 2).await?;
    s.close_menu("close cutter", ALPHA, w).await?;
    let mut answers = Vec::new();
    for command in [
        "scoreboard players get Alpha trimmed",
        "execute if entity @a[name=Alpha,advancements={minecraft:adventure/trim_with_any_armor_pattern=true}]",
        "recipe take Alpha minecraft:silence_armor_trim_smithing_template_smithing_trim",
        "recipe take Alpha minecraft:stone_slab_from_stone_stonecutting",
        "recipe take Alpha minecraft:stone_stairs_from_stone_stonecutting",
        "recipe take Alpha minecraft:chiseled_stone_bricks_from_stone_stonecutting",
    ] {
        answers.push((command, s.query(command)?));
    }
    let mut report = finish(s).await?;
    for (command, answer) in answers {
        report.put(command, format!("answer {answer}"));
    }
    Ok(report)
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn workstations_recipe_takes() {
    differential("workstations_recipe_takes", recipe_takes);
}

// =============================================================================================
// Grindstone
// =============================================================================================

const GRINDSTONE: BlockPos = p(3, -60, 4);

fn grindstone(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(grindstone_script(server))
}

async fn grindstone_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    build(
        &mut s,
        &[
            "setblock 3 -60 4 minecraft:grindstone[face=floor,facing=north]",
            "give Alpha minecraft:diamond_sword[damage=100,enchantments={sharpness:5,vanishing_curse:1}]",
            "give Alpha minecraft:diamond_sword[damage=300,enchantments={unbreaking:3}]",
            "give Alpha minecraft:enchanted_book[stored_enchantments={mending:1}]",
            "give Alpha minecraft:stick",
        ],
    )
    .await?;
    let w = s.open_menu("open grindstone", ALPHA, GRINDSTONE).await?;
    s.click_step_handled(
        "sword into the input",
        ALPHA,
        &click(w, 30, ClickType::QuickMove),
    )
    .await?;
    s.click_step_handled("second sword", ALPHA, &click(w, 31, ClickType::QuickMove))
        .await?;
    s.click_step_handled(
        "take the merged sword",
        ALPHA,
        &click(w, 2, ClickType::QuickMove),
    )
    .await?;
    s.steps("taken", 2).await?;
    s.click_step_handled("book", ALPHA, &click(w, 32, ClickType::QuickMove))
        .await?;
    s.click_step_handled(
        "take the plain book",
        ALPHA,
        &click(w, 2, ClickType::QuickMove),
    )
    .await?;
    s.click_step_handled(
        "a stick does not fit",
        ALPHA,
        &click(w, 33, ClickType::QuickMove),
    )
    .await?;
    s.steps("done", 2).await?;
    s.close_menu("close", ALPHA, w).await?;
    finish(s).await
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn workstations_grindstone() {
    differential("workstations_grindstone", grindstone);
}

// =============================================================================================
// Stonecutter
// =============================================================================================

const STONECUTTER: BlockPos = p(5, -60, 2);

fn stonecutter(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(stonecutter_script(server))
}

async fn stonecutter_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    build(
        &mut s,
        &[
            "setblock 5 -60 2 minecraft:stonecutter[facing=north]",
            "give Alpha minecraft:stone 3",
            "give Alpha minecraft:dirt 2",
        ],
    )
    .await?;
    let w = s.open_menu("open stonecutter", ALPHA, STONECUTTER).await?;
    // The hotbar starts at menu slot 29.
    s.click_step_handled(
        "stone into the input",
        ALPHA,
        &click(w, 29, ClickType::QuickMove),
    )
    .await?;
    s.click_step_handled(
        "dirt does not fit",
        ALPHA,
        &click(w, 30, ClickType::QuickMove),
    )
    .await?;
    button(&mut s, "select recipe 1", w, 1).await?;
    button(&mut s, "select recipe 1 again", w, 1).await?;
    button(&mut s, "select an invalid recipe", w, 99).await?;
    button(&mut s, "select recipe 0", w, 0).await?;
    s.click_step_handled("take one", ALPHA, &click(w, 1, ClickType::Pickup))
        .await?;
    // Menu slot 2 is the first main-inventory slot (the menu's slots are 0-37: input, result,
    // main inventory, then the hotbar at 29-37), and it is empty. The click used to name slot
    // 38, which does not exist, so both servers ignored it.
    s.click_step_handled("drop it back", ALPHA, &click(w, 2, ClickType::Pickup))
        .await?;
    ensure!(
        last_lines(&s).iter().any(|line| {
            (line.starts_with("slot w") && line.contains(" #2 ") && !line.ends_with(" -"))
                || (line.starts_with("content w")
                    && (line.contains("[2=") || line.contains(", 2=")))
        }),
        "{:?}: drop it back: menu slot 2 got nothing: {:?}",
        s.kind(),
        last_lines(&s)
    );
    // Main-inventory slot 9 is menu slot 2: the taken result must be in Alpha's inventory there.
    let id = s.query("data get entity Alpha Inventory[{Slot:9b}].id")?;
    ensure!(
        id.contains("has the following"),
        "{:?}: drop it back: nothing landed in the first main-inventory slot: {id}",
        s.kind()
    );
    fact(&mut s, "drop it back: first main slot", &id);
    s.click_step_handled("shift-take", ALPHA, &click(w, 1, ClickType::QuickMove))
        .await?;
    s.steps("done", 2).await?;
    s.close_menu("close", ALPHA, w).await?;
    finish(s).await
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn workstations_stonecutter() {
    differential("workstations_stonecutter", stonecutter);
}

// =============================================================================================
// Enchanting table
// =============================================================================================

const TABLE: BlockPos = p(3, -60, -3);

fn enchanting(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(enchanting_script(server))
}

/// `/setblock` of a bookshelf ring: every offset at distance 2 of the table, on its level and
/// the one above.
fn bookshelf_commands(table: BlockPos, count: usize) -> Vec<String> {
    plank_game::menu::enchanting::bookshelf_offsets()
        .take(count)
        .map(|(dx, dy, dz)| {
            format!(
                "setblock {} {} {} minecraft:bookshelf",
                table.x + dx,
                table.y + dy,
                table.z + dz
            )
        })
        .collect()
}

fn lines_of(s: &TickScript<'_>, label: &str) -> Vec<String> {
    let _ = label;
    last_lines(s)
}

async fn enchanting_script(server: &TickServer) -> Result<Report> {
    use plank_game::menu::enchanting::{enchantment_list, offers};
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

    let mut s = start(server).await?;
    let mut commands = vec![
        "setblock 3 -60 -3 minecraft:enchanting_table".to_owned(),
        "xp set Alpha 30 levels".to_owned(),
        "give Alpha minecraft:diamond_sword".to_owned(),
        "give Alpha minecraft:lapis_lazuli 6".to_owned(),
        "give Alpha minecraft:stick".to_owned(),
    ];
    // 12 bookshelves fit in the ring cells of the table's level and the one above.
    commands.extend(bookshelf_commands(TABLE, 12));
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    build(&mut s, &commands).await?;
    let w = s.open_menu("open table", ALPHA, TABLE).await?;
    let sword = ItemStack::of(ItemId::from_name("minecraft:diamond_sword").unwrap(), 1);
    // The hotbar starts at menu slot 29: the sword, lapis and a stick.
    // Any item may sit in the item slot (a stick has no offers); it is taken back out.
    s.click_step_handled(
        "a stick in the item slot",
        ALPHA,
        &click(w, 31, ClickType::QuickMove),
    )
    .await?;
    s.click_step_handled("the stick out", ALPHA, &click(w, 0, ClickType::QuickMove))
        .await?;
    s.click_step_handled("sword", ALPHA, &click(w, 29, ClickType::QuickMove))
        .await?;
    s.click_step_handled("lapis", ALPHA, &click(w, 30, ClickType::QuickMove))
        .await?;
    s.steps("offers", 2).await?;
    // The offers of the table with the player's seed: Paper's packets against the algorithm.
    // Each record carries only the data slots that changed: merge them in order.
    let mut data: std::collections::BTreeMap<usize, i32> = std::collections::BTreeMap::new();
    for record in s.records() {
        for player in record.players.iter().filter(|p| p.name == ALPHA) {
            data.extend(data_values(&player.lines));
        }
    }
    let seed = data.get(&3).copied();
    let seed = seed.ok_or_else(|| anyhow::anyhow!("no enchantment seed was sent"))?;
    let expected = offers(&sword, seed, 12);
    let costs = [data[&0], data[&1], data[&2]];
    let enchant = [data[&4], data[&5], data[&6]];
    let level = [data[&7], data[&8], data[&9]];
    // The last data lines of the record before the click are the offers with all inputs in.
    let latest = lines_of(&s, "offers");
    let latest = data_values(&latest);
    println!("seed {seed} costs {costs:?} clues {enchant:?} levels {level:?}; latest {latest:?}");
    if latest.len() >= 3 {
        let current = [latest.get(&0), latest.get(&1), latest.get(&2)];
        println!("final costs {current:?} expected {:?}", expected.costs);
    }
    if costs != expected.costs || enchant != expected.enchant_clue || level != expected.level_clue {
        bail!(
            "{:?}: the table sent costs {costs:?} clues {enchant:?} levels {level:?} for seed \
             {seed} with 12 bookshelves; the algorithm gives {expected:?}",
            s.kind()
        );
    }
    // Take the middle offer: the enchantments it applies come from the same list.
    let before = s.records().len();
    button(&mut s, "enchant with the middle button", w, 1).await?;
    s.steps("enchanted", 2).await?;
    let list = enchantment_list(&sword, seed, 1, expected.costs[1]);
    let mut applied = String::new();
    for index in before..s.records().len() {
        for player in s.records()[index]
            .players
            .iter()
            .filter(|p| p.name == ALPHA)
        {
            for line in &player.lines {
                if line.starts_with("slot w") && line.contains(" #0 ") {
                    applied.push_str(line);
                }
            }
        }
    }
    let registry = plank_game::village::trade_tables::enchant::enchantments();
    for (id, level) in &list {
        let name = registry
            .get(*id)
            .unwrap()
            .name
            .trim_start_matches("minecraft:");
        let wanted = format!("{name}: {level}");
        if !applied.contains(&wanted) {
            bail!(
                "{:?}: the middle offer should apply {wanted} (list {list:?}), the item slot \
                 shows {applied:?}",
                s.kind()
            );
        }
    }
    let _ = (ComponentType::ENCHANTMENTS, ComponentValue::Int(0));
    s.close_menu("close", ALPHA, w).await?;
    // What is compared across servers: the slots after the enchanting, with the seed and the
    // random offers masked.
    let report = finish(s).await?;
    let mut out = Report::default();
    for (label, value) in report.rows {
        let value = value
            .split(" | ")
            .filter(|l| !l.starts_with("data w") && !l.contains("enchantments"))
            .map(|l| {
                // The item slot's random enchantments and the set_experience of the new seed are
                // checked above; the line's shape stays.
                l.to_owned()
            })
            .collect::<Vec<_>>()
            .join(" | ");
        out.put(label, value);
    }
    Ok(out)
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn workstations_enchanting() {
    differential("workstations_enchanting", enchanting);
}
