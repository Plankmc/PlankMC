//! M7 W5-R: recipes, the recipe book and crafting on Plank and on a throwaway Paper 26.3,
//! driven by the same script (M7+M8 design §3 W5, §4; research `recipes.md` §7, spike S7).
//!
//! [`recipes_differential`] runs one script against an in-process Plank and against a
//! throwaway Paper and compares, as normalised rows (`plank_testkit::inventory_cases`):
//!
//! * the join: the position of `update_recipes`, `recipe_book_settings` and the (empty,
//!   replacing) `recipe_book_add` among the join packets; `update_recipes` itself (each
//!   property set as a set, since Paper sends hash-ordered sets in a hash-ordered map; the
//!   stonecutter list entry by entry, in order); the first-tick `crafting_table` unlock;
//! * `/recipe give|take` of single recipes and of `*` (every entry of the 1746-entry
//!   `recipe_book_add` in order, display ids, groups, categories, ingredients and flags; the
//!   `recipe_book_remove` ids), unlocks from inventory changes, and the replacing
//!   `recipe_book_add` of a rejoin as a set (Paper iterates an identity hash set);
//! * crafting in the 2x2 grid and a crafting table: results, taking, shift-crafting, throwing
//!   from the result (Paper's full resend after a click on a result), closing with items in
//!   the grid; recipe-book placement (`place_recipe`) with enough items, repeated (+1), with
//!   Shift, without items (`place_ghost_recipe`), for a recipe the player does not know, an
//!   unknown display id and another window; Paper's packet limiter (the 20th `place_recipe`
//!   within 4 s and later ones are dropped); `limited_crafting`; the book settings and a seen
//!   recipe across a rejoin.
//!
//! Inventories are built so that only one item satisfies each ingredient (Paper picks among
//! several by identity hash order). Where Paper and Plank differ on purpose,
//! [`KNOWN_RECIPES`] pins both values with the reason.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_recipes::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// One linear script.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    ClickType, InteractionHand, RecipeBookAdd, RecipeBookChangeSettings, RecipeBookSeenRecipe,
    RecipeBookType, UpdateRecipes,
};
use plank_protocol::types::direction;
use plank_protocol::{State, decode_exact};
use plank_testkit::client::JoinTrace;
use plank_testkit::inventory_cases::{
    Expect, Known, Options, PICKUP_WAIT, Report, STONE_FLOOR, Script, Server, advancement_packets,
    assert_rows, blind, rows, side_by_side,
};
use plank_types::BlockPos;

/// The crafting table.
const TABLE: BlockPos = BlockPos::new(2, -60, -1);
/// The quiet period of the script. Measured on the test host (T1): the longest wait between two
/// rendered packets of one step was 47 ms on Paper and 49 ms on Plank (no block events or
/// timers in this script), so 300 ms leaves five ticks of margin.
const QUIET: Duration = Duration::from_millis(300);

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

const OPTIONS: Options = Options { recipes: true };

/// One recorded step of Alpha (see `differential_inventory.rs`).
macro_rules! step {
    ($s:ident, $label:expr, |$p:ident| $body:expr) => {
        step!($s, $label, Duration::ZERO, |$p| $body)
    };
    ($s:ident, $label:expr, $wait:expr, |$p:ident| $body:expr) => {{
        let marks = $s.begin();
        let before = $s.sequence("Alpha")?;
        {
            let $p = $s.session("Alpha")?;
            $body.await?;
        }
        $s.handled_since("Alpha", before).await?;
        if $wait > Duration::ZERO {
            $s.wait($wait).await?;
        }
        $s.end($label, &marks).await?;
    }};
}

/// The names of the join packets that place the recipe packets, in order, up to the first
/// container content.
fn join_order(trace: &JoinTrace) -> String {
    let mut names = Vec::new();
    for packet in trace.in_state(State::Play) {
        if matches!(
            packet.id,
            cb::LOGIN
                | cb::CHANGE_DIFFICULTY
                | cb::PLAYER_ABILITIES
                | cb::SET_HELD_SLOT
                | cb::UPDATE_RECIPES
                | cb::ENTITY_EVENT
                | cb::COMMANDS
                | cb::RECIPE_BOOK_SETTINGS
                | cb::RECIPE_BOOK_ADD
                | cb::PLAYER_POSITION
                | cb::CONTAINER_SET_CONTENT
        ) {
            names.push(packet.name().trim_start_matches("minecraft:"));
        }
        if packet.id == cb::CONTAINER_SET_CONTENT {
            break;
        }
    }
    names.join(" ")
}

/// `update_recipes` of the join: one row per property set (items as a sorted set), the set
/// of keys, and one row per stonecutter entry (in order).
fn update_recipes_rows(trace: &JoinTrace, report: &mut Report) -> Result<()> {
    let packet = trace
        .first(State::Play, cb::UPDATE_RECIPES)
        .context("no update_recipes")?;
    let update: UpdateRecipes = decode_exact(&packet.body)?;
    let mut sets: BTreeMap<String, Vec<i32>> = BTreeMap::new();
    for set in &update.property_sets {
        let mut items: Vec<i32> = set.items.iter().map(|i| i.0).collect();
        items.sort_unstable();
        sets.insert(set.key.to_string(), items);
    }
    report.put(
        "update_recipes: property set keys",
        sets.keys().cloned().collect::<Vec<_>>().join(" "),
    );
    for (key, items) in &sets {
        report.put(
            format!("update_recipes: property set {key}"),
            format!("{items:?}"),
        );
    }
    report.put(
        "update_recipes: stonecutter entries",
        update.stonecutter.len().to_string(),
    );
    for (i, entry) in update.stonecutter.iter().enumerate() {
        report.put(
            format!("update_recipes: stonecutter #{i}"),
            format!("{entry:?}"),
        );
    }
    Ok(())
}

/// The display id of the single entry of the last `recipe_book_add` since `from`.
fn added_display(trace: &JoinTrace, from: usize) -> Result<i32> {
    let packet = trace
        .play_since(from, cb::RECIPE_BOOK_ADD)
        .last()
        .context("no recipe_book_add")?;
    let add: RecipeBookAdd = decode_exact(&packet.body)?;
    Ok(add
        .entries
        .first()
        .context("an empty recipe_book_add")?
        .contents
        .id
        .0)
}

/// Runs `command` through RCON (recorded) and returns the display id it added.
async fn give_recipe(s: &mut Script<'_>, recipe: &str) -> Result<i32> {
    let from = s.session("Alpha")?.mark();
    s.rcon(&format!("recipe give Alpha {recipe}")).await?;
    added_display(s.session("Alpha")?.trace(), from)
}

async fn recipes(s: &mut Script<'_>) -> Result<()> {
    s.join("Alpha").await?;
    {
        let trace = s.session("Alpha")?.trace().clone();
        s.put("join order", join_order(&trace));
        update_recipes_rows(&trace, &mut s.report)?;
    }
    s.put_join("Alpha", "join", OPTIONS)?;
    s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
    s.quietly(STONE_FLOOR).await?;
    s.quietly("setblock 2 -60 -1 minecraft:crafting_table")
        .await?;

    // ---- /recipe and unlocks ---------------------------------------------------------------
    let stick = give_recipe(s, "minecraft:stick").await?;
    let planks = give_recipe(s, "minecraft:oak_planks").await?;
    let pickaxe = give_recipe(s, "minecraft:diamond_pickaxe").await?;
    let apple = give_recipe(s, "minecraft:golden_apple").await?;
    s.rcon("recipe give Alpha minecraft:stick").await?;
    s.rcon("recipe take Alpha minecraft:golden_apple").await?;
    s.rcon("recipe take Alpha minecraft:stick").await?;
    s.rcon("give Alpha minecraft:oak_log 3").await?;
    s.rcon("recipe give Alpha minecraft:stick").await?;

    // ---- A crafting table ------------------------------------------------------------------
    step!(s, "open the crafting table", |p| p.use_item_on(
        InteractionHand::MainHand,
        TABLE,
        direction::UP,
        [0.5, 1.0, 0.5]
    ));
    let w = s.open_menu("Alpha")?;
    step!(s, "table: place planks", |p| p
        .place_recipe(w, planks, false));
    step!(s, "table: place planks again", |p| p
        .place_recipe(w, planks, false));
    step!(s, "table: place planks with shift", |p| p
        .place_recipe(w, planks, true));
    step!(s, "table: take the result", |p| p.click(&blind(
        w,
        0,
        0,
        ClickType::Pickup
    )));
    step!(s, "table: planks into 21", |p| p.click(&blind(
        w,
        21,
        0,
        ClickType::Pickup
    )));
    step!(s, "table: place planks once more", |p| p
        .place_recipe(w, planks, false));
    step!(s, "table: shift-craft", |p| p.click(&blind(
        w,
        0,
        0,
        ClickType::QuickMove
    )));
    step!(s, "table: place sticks", |p| p
        .place_recipe(w, stick, false));
    step!(
        s,
        "table: throw one craft from the result",
        PICKUP_WAIT,
        |p| p.click(&blind(w, 0, 0, ClickType::Throw))
    );
    step!(s, "table: shift-craft sticks", |p| p.click(&blind(
        w,
        0,
        0,
        ClickType::QuickMove
    )));
    step!(s, "table: place a recipe not known", |p| p
        .place_recipe(w, apple, false));
    step!(s, "table: place an unknown display id", |p| p
        .place_recipe(w, 99_999, false));
    step!(s, "table: place into another window", |p| p.place_recipe(
        w + 1,
        planks,
        false
    ));
    step!(s, "table: ghost recipe", |p| p
        .place_recipe(w, pickaxe, false));
    // Paper's limiter: 25 at once, the 20th and later are dropped.
    let marks = s.begin();
    for _ in 0..25 {
        s.session("Alpha")?.place_recipe(w, pickaxe, false).await?;
    }
    s.handled("Alpha").await?;
    s.end("table: 25 place_recipe at once", &marks).await?;
    let ghosts = s.events_of("Alpha", marks[0].unwrap_or(0), OPTIONS)?;
    s.put(
        "table: answers to 25 place_recipe at once",
        ghosts
            .iter()
            .filter(|l| l.starts_with("ghost"))
            .count()
            .to_string(),
    );
    // The limiter counts over 4 s.
    s.wait(Duration::from_millis(4500)).await?;
    step!(s, "table: ghost recipe after the window", |p| p
        .place_recipe(w, pickaxe, false));
    step!(s, "table: planks for the close", |p| p
        .place_recipe(w, planks, false));
    step!(s, "table: close with a log in the grid", |p| p.close(w));

    // ---- limited_crafting --------------------------------------------------------------------
    s.quietly("gamerule limited_crafting true").await?;
    s.rcon("recipe take Alpha minecraft:oak_planks").await?;
    s.rcon("clear Alpha").await?;
    s.rcon("give Alpha minecraft:oak_log 2").await?;
    let logs: i16 = 36;
    step!(s, "limited: take logs", |p| p.click(&blind(
        0,
        logs,
        0,
        ClickType::Pickup
    )));
    step!(s, "limited: one log into the grid", |p| p.click(&blind(
        0,
        1,
        1,
        ClickType::Pickup
    )));
    step!(s, "limited: logs back", |p| p.click(&blind(
        0,
        logs,
        0,
        ClickType::Pickup
    )));
    step!(s, "limited: close", |p| p.close(0));
    s.quietly("gamerule limited_crafting false").await?;

    // ---- The 2x2 grid with the book --------------------------------------------------------
    // The 2x2 grid with the book last: window 0 sends one result update per grid slot the
    // placement sets (no `placingRecipe` guard there, unlike the crafting table).
    s.quietly("recipe give Alpha minecraft:oak_planks").await?;
    s.quietly("clear Alpha").await?;
    s.quietly("give Alpha minecraft:oak_log 3").await?;
    step!(s, "inventory: place planks", |p| p
        .place_recipe(0, planks, false));
    step!(s, "inventory: take the result", |p| p.click(&blind(
        0,
        0,
        0,
        ClickType::Pickup
    )));
    step!(s, "inventory: planks into 20", |p| p.click(&blind(
        0,
        20,
        0,
        ClickType::Pickup
    )));
    step!(s, "inventory: place planks with shift", |p| p
        .place_recipe(0, planks, true));
    step!(s, "inventory: close with logs in the grid", |p| p.close(0));

    // ---- Everything, then nothing, then everything ---------------------------------------
    s.rcon("recipe take Alpha *").await?;
    let from = s.session("Alpha")?.mark();
    s.rcon("recipe give Alpha *").await?;
    {
        let trace = s.session("Alpha")?.trace().clone();
        let mut n = 0;
        for packet in trace.play_since(from, cb::RECIPE_BOOK_ADD) {
            let add: RecipeBookAdd = decode_exact(&packet.body)?;
            for entry in &add.entries {
                s.put(format!("recipe give *: entry #{n}"), format!("{entry:?}"));
                n += 1;
            }
        }
        s.put("recipe give *: entries", n.to_string());
    }

    // ---- Book settings and a seen recipe across a rejoin ---------------------------------
    step!(s, "book settings", |p| async {
        p.send(&RecipeBookChangeSettings {
            book_type: RecipeBookType::Crafting,
            is_open: true,
            is_filtering: true,
        })
        .await?;
        p.send(&RecipeBookChangeSettings {
            book_type: RecipeBookType::Smoker,
            is_open: true,
            is_filtering: false,
        })
        .await
    });
    step!(s, "seen stick", |p| p.send(&RecipeBookSeenRecipe {
        recipe: plank_protocol::types::VarInt(stick),
    }));
    s.quit("Alpha").await?;
    s.join("Alpha").await?;
    s.put_join("Alpha", "rejoin", OPTIONS)?;
    let trace = s.session("Alpha")?.trace().clone();
    s.put("rejoin order", join_order(&trace));
    Ok(())
}

async fn recipes_report(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha"], OPTIONS)
        .unwrap()
        .with_quiet(QUIET);
    if let Err(e) = recipes(&mut s).await {
        println!("recipes: script failed: {e:#}");
        s.put("recipes: error", format!("{e:#}"));
    }
    let advancements: usize = s
        .players
        .iter()
        .filter_map(|p| p.session.as_ref())
        .map(|session| advancement_packets(session.trace(), 0))
        .sum();
    s.put(
        "update_advancements packets after the last join",
        advancements.to_string(),
    );
    s.finish().await.unwrap()
}

/// Paper and Plank differences of [`recipes_differential`].
const KNOWN_RECIPES: &[Known] = &[
    Known {
        label: "rcon: give Alpha minecraft:oak_log 2 @Alpha",
        paper: Expect::Is(
            "add_entity E1 type 74 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 oak_log] | sound 654 source 7 at (4, -480, 4) volume 0.2 | slot w0 s13 #36 2 oak_log | entity_data E1 [8=1 oak_log] | remove [E1]",
        ),
        plank: Expect::Is(
            "sound 654 source 7 at (4, -480, 4) volume 0.2 | slot w0 s13 #36 2 oak_log",
        ),
        why: WHY_GIVE,
    },
    Known {
        label: "join order",
        paper: Expect::Is(
            "login change_difficulty player_abilities set_held_slot update_recipes entity_event recipe_book_settings recipe_book_add player_position container_set_content",
        ),
        plank: Expect::Is(
            "login change_difficulty player_abilities set_held_slot update_recipes entity_event commands recipe_book_settings recipe_book_add player_position container_set_content",
        ),
        why: WHY_COMMANDS_ASYNC,
    },
    Known {
        label: "rcon: give Alpha minecraft:oak_log 3 @Alpha",
        paper: Expect::Is(
            "add_entity E1 type 74 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 oak_log] | sound 654 source 7 at (4, -480, 4) volume 0.2 | recipe_book_add [171:3 1019:3] | slot w0 s5 #36 3 oak_log | entity_data E1 [8=1 oak_log] | remove [E1]",
        ),
        plank: Expect::Is(
            "sound 654 source 7 at (4, -480, 4) volume 0.2 | recipe_book_add [171:3 1019:3] | slot w0 s5 #36 3 oak_log",
        ),
        why: WHY_GIVE,
    },
    Known {
        label: "rejoin order",
        paper: Expect::Is(
            "login change_difficulty player_abilities set_held_slot update_recipes entity_event recipe_book_settings recipe_book_add player_position container_set_content",
        ),
        plank: Expect::Is(
            "login change_difficulty player_abilities set_held_slot update_recipes entity_event commands recipe_book_settings recipe_book_add player_position container_set_content",
        ),
        why: WHY_COMMANDS_ASYNC,
    },
];

/// Paper's asynchronous command tree.
const WHY_COMMANDS_ASYNC: &str = "Paper builds the command tree on its asynchronous command \
    pool and hands it back to the main thread, so it always comes after the whole join \
    sequence (both window-0 sends), but whether it precedes the first tick's packets depends on \
    that pool; Plank sends commands where vanilla does, right after the permission level, as \
    it does for /op (the M6 commands suite pins the same Paper behaviour). Intentional";
/// `/give` and its fake item.
const WHY_GIVE: &str = "/give spawns no fake pickup item on Plank (Paper: add_entity, data \
    and remove of the fake item; M7 W3 known difference \"/give pickup animation\")";

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn recipes_differential() {
    log_to_stdout();
    // Side by side: the Plank half on its own thread once Paper is up.
    let (paper, plank) = side_by_side(
        |started| {
            let world = tempfile::tempdir().unwrap();
            let server = Server::paper(&world.path().join("new")).unwrap();
            started.now();
            server.prepare().unwrap();
            runtime().block_on(recipes_report(&server))
        },
        || {
            let server = Server::plank_new().unwrap();
            server.prepare().unwrap();
            runtime().block_on(recipes_report(&server))
        },
    );
    assert_rows("recipes_differential", &rows(&paper, &plank), KNOWN_RECIPES);
}

// =============================================================================================
// Order of simultaneous advancement completions
// =============================================================================================

/// What Alpha received since `from`, in order: each `recipe_book_add`'s display ids and each
/// chat announcement. A completion's rewards (the recipe) come before its announcement, and
/// the next completion after both, so this is the order the advancements finished in.
fn completion_trace(trace: &JoinTrace, from: usize) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for packet in trace.packets.iter().skip(from) {
        if packet.state != State::Play {
            continue;
        }
        if packet.id == cb::RECIPE_BOOK_ADD {
            let add: RecipeBookAdd = decode_exact(&packet.body)?;
            let ids: Vec<String> = add
                .entries
                .iter()
                .map(|entry| entry.contents.id.0.to_string())
                .collect();
            out.push(format!("recipe {}", ids.join(" ")));
        } else if packet.id == cb::SYSTEM_CHAT {
            let message = plank_testkit::client::SystemMessage::from_body(&packet.body)?;
            out.push(format!("chat {:?}", message.component));
        }
    }
    Ok(out)
}

/// The recipes and the announcements as two ordered lists. Plank queues the chat announcement
/// of a completion until the trigger is over (it is broadcast to every player), where Paper
/// sends it between that completion's recipe and the next one, so the two lists are compared
/// each in its own order, not interleaved (`docs/known-differences.md`).
fn put_completions(s: &mut Script<'_>, what: &str, trace: &[String]) {
    let recipes = trace.iter().filter(|l| l.starts_with("recipe"));
    for (n, line) in recipes.enumerate() {
        s.put(format!("{what}: recipe #{n}"), line.clone());
    }
    let chats = trace.iter().filter(|l| l.starts_with("chat"));
    for (n, line) in chats.enumerate() {
        s.put(format!("{what}: announcement #{n}"), line.clone());
    }
}

/// The recipe advancements one iron ingot can complete (`has_iron_ingot` of
/// `inventory_changed`), in the manager's order.
fn iron_recipe_advancements() -> Vec<String> {
    use plank_game::advancement::AdvancementManager;
    let manager = AdvancementManager::vanilla();
    let iron = plank_items::ItemId::from_name("minecraft:iron_ingot").unwrap();
    let mut ids: Vec<String> = Vec::new();
    for (a, c) in manager.inventory_candidates(Some(iron)) {
        let advancement = manager.get(a).unwrap();
        let name = &advancement.criteria[c].name;
        if advancement.id.starts_with("minecraft:recipes/")
            && name == "has_iron_ingot"
            && !ids.contains(&advancement.id)
        {
            ids.push(advancement.id.clone());
        }
    }
    ids.sort();
    ids
}

async fn advancement_order(s: &mut Script<'_>) -> Result<()> {
    s.join("Alpha").await?;
    s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
    s.quietly("gamemode survival Alpha").await?;

    // A new player: one iron ingot completes smelt_iron and a number of recipe advancements
    // at once, fired in the order of the player's full listener table.
    let from = s.session("Alpha")?.mark();
    s.quietly("give Alpha minecraft:iron_ingot 1").await?;
    let new_player = completion_trace(s.session("Alpha")?.trace(), from)?;
    anyhow::ensure!(
        new_player
            .iter()
            .filter(|l| l.starts_with("recipe"))
            .count()
            >= 5,
        "a new player: too few completions: {new_player:?}"
    );
    put_completions(s, "new player", &new_player);

    // A player whose maps are rebuilt by revokes: everything done (every map dropped), then
    // 14 recipe advancements revoked in reverse order (the table of 16 grows to 32 on the
    // 13th key), one iron ingot again: only those can complete, in the order of the new map.
    s.quietly("advancement grant Alpha everything").await?;
    s.quietly("recipe take Alpha *").await?;
    s.quietly("clear Alpha").await?;
    let ids = iron_recipe_advancements();
    anyhow::ensure!(
        ids.len() >= 14,
        "only {} iron recipe advancements",
        ids.len()
    );
    for id in ids.iter().take(14).rev() {
        s.quietly(&format!("advancement revoke Alpha only {id}"))
            .await?;
    }
    let from = s.session("Alpha")?.mark();
    s.quietly("give Alpha minecraft:iron_ingot 1").await?;
    let rebuilt = completion_trace(s.session("Alpha")?.trace(), from)?;
    anyhow::ensure!(
        rebuilt.iter().filter(|l| l.starts_with("recipe")).count() == 14,
        "revoked: expected 14 completions: {rebuilt:?}"
    );
    put_completions(s, "revoked 14", &rebuilt);
    Ok(())
}

async fn advancement_order_report(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha"], OPTIONS)
        .unwrap()
        .with_quiet(QUIET);
    advancement_order(&mut s)
        .await
        .unwrap_or_else(|e| panic!("advancement order script failed: {e:#}"));
    s.finish().await.unwrap()
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn advancement_completion_order() {
    log_to_stdout();
    let (paper, plank) = side_by_side(
        |started| {
            let world = tempfile::tempdir().unwrap();
            let server = Server::paper(&world.path().join("new")).unwrap();
            started.now();
            server.prepare().unwrap();
            runtime().block_on(advancement_order_report(&server))
        },
        || {
            let server = Server::plank_new().unwrap();
            server.prepare().unwrap();
            runtime().block_on(advancement_order_report(&server))
        },
    );
    assert_rows("advancement_completion_order", &rows(&paper, &plank), &[]);
}

// =============================================================================================
// Sign text on items: the fixed-size list wire form
// =============================================================================================

/// The oak sign stacks (as the encoded stack, component bytes included) of the slot packets
/// Alpha received since `from`.
fn sign_stacks(trace: &JoinTrace, from: usize) -> Result<Vec<plank_protocol::types::EncodedStack>> {
    let mut out = Vec::new();
    for packet in trace.packets.iter().skip(from) {
        if packet.state != State::Play {
            continue;
        }
        let stack = if packet.id == cb::CONTAINER_SET_SLOT {
            plank_testkit::stacks::decode_container_set_slot(&packet.body)?.stack
        } else if packet.id == cb::SET_PLAYER_INVENTORY {
            plank_testkit::stacks::decode_set_player_inventory(&packet.body)?.stack
        } else {
            continue;
        };
        if plank_testkit::stacks::decode_stack(&stack)?.item().name() == "minecraft:oak_sign" {
            out.push(stack);
        }
    }
    Ok(out)
}

async fn sign_item_wire(s: &mut Script<'_>) -> Result<()> {
    s.join("Alpha").await?;
    s.quietly("tp Alpha 0.5 -60 0.5 0 90").await?;
    s.quietly(STONE_FLOOR).await?;
    s.quietly("gamemode creative Alpha").await?;
    let from = s.session("Alpha")?.mark();
    s.quietly(
        "item replace entity Alpha hotbar.1 with minecraft:oak_sign[minecraft:sign_text_front=\
         {messages:[\"one\",\"two\",\"three\",\"four\"],color:\"red\",has_glowing_text:true}]",
    )
    .await?;
    let stacks = sign_stacks(s.session("Alpha")?.trace(), from)?;
    let sent = stacks
        .last()
        .context("no slot packet with the sign")?
        .clone();
    s.put("sign slot packet: stack", format!("{sent:?}"));
    let stack = plank_testkit::stacks::decode_stack(&sent)?;
    anyhow::ensure!(
        format!("{stack:?}").contains("four"),
        "the sign stack carries no text: {stack:?}"
    );
    // The creative client sends the stack back and places it.
    s.session("Alpha")?.creative_slot(37, &stack).await?;
    s.session("Alpha")?.set_carried_item(1).await?;
    s.wait(Duration::from_millis(500)).await?;
    s.session("Alpha")?
        .use_item_on(
            InteractionHand::MainHand,
            BlockPos::new(2, -61, 2),
            direction::UP,
            [0.5, 1.0, 0.5],
        )
        .await?;
    s.wait(Duration::from_millis(1000)).await?;
    // One path per line: Paper cuts a long answer short.
    for (n, word) in ["one", "two", "three", "four"].iter().enumerate() {
        let answer = s
            .rcon(&format!("data get block 2 -60 2 front_text.messages[{n}]"))
            .await?;
        anyhow::ensure!(
            answer.contains(word),
            "line {n} of the placed sign is not {word}: {answer}"
        );
    }
    let answer = s.rcon("data get block 2 -60 2 front_text.color").await?;
    anyhow::ensure!(answer.contains("red"), "the placed sign's colour: {answer}");
    Ok(())
}

async fn sign_item_wire_report(server: &Server) -> Report {
    let mut s = Script::new(server, &["Alpha"], OPTIONS)
        .unwrap()
        .with_quiet(QUIET);
    sign_item_wire(&mut s)
        .await
        .unwrap_or_else(|e| panic!("sign item wire script failed: {e:#}"));
    s.finish().await.unwrap()
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn sign_text_item_wire() {
    log_to_stdout();
    let (paper, plank) = side_by_side(
        |started| {
            let world = tempfile::tempdir().unwrap();
            let server = Server::paper(&world.path().join("new")).unwrap();
            started.now();
            server.prepare().unwrap();
            runtime().block_on(sign_item_wire_report(&server))
        },
        || {
            let server = Server::plank_new().unwrap();
            server.prepare().unwrap();
            runtime().block_on(sign_item_wire_report(&server))
        },
    );
    assert_rows("sign_text_item_wire", &rows(&paper, &plank), &[]);
}
