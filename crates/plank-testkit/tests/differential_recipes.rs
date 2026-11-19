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
//! cargo nextest run -p plank-testkit --features docker --test differential_recipes \
//!     --run-ignored all -j 1
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// One linear script.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    ClickType, InteractionHand, RecipeBookAdd, RecipeBookChangeSettings, RecipeBookSeenRecipe,
    RecipeBookType, UpdateRecipes,
};
use plank_protocol::types::direction;
use plank_protocol::{State, decode_exact};
use plank_testkit::client::JoinTrace;
use plank_testkit::inventory_cases::{
    Expect, JOIN_MESSAGE, Known, Options, PICKUP_WAIT, Report, STONE_FLOOR, Script, Server,
    advancement_packets, assert_rows, blind, rows,
};
use plank_types::BlockPos;

/// The crafting table.
const TABLE: BlockPos = BlockPos::new(2, -60, -1);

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
        {
            let $p = $s.session("Alpha")?;
            $body.await?;
        }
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
    // The 2x2 grid with the book last: Paper sends one result update per cleared grid slot
    // there (pinned), which shifts every later window-0 state id.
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
    let mut s = Script::new(server, &["Alpha"], OPTIONS).unwrap();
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
    JOIN_MESSAGE,
    Known {
        label: "rcon: clear Alpha @Alpha",
        paper: Expect::Is("slot w0 s10 #20 - | slot w0 s11 #36 - | slot w0 s12 #0 -"),
        plank: Expect::Is("slot w0 s10 #20 - | slot w0 s11 #36 -"),
        why: WHY_CLEAR_RESULT,
    },
    Known {
        label: "rcon: give Alpha minecraft:oak_log 2 answer",
        paper: Expect::Is("Gave 2 [Oak Log] to Alpha"),
        plank: Expect::Is("Gave 2 [block.minecraft.oak_log] to Alpha"),
        why: WHY_RCON_ITEM_NAMES,
    },
    Known {
        label: "rcon: give Alpha minecraft:oak_log 2 @Alpha",
        paper: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 oak_log] | sound 915 source 7 at (4, -480, 4) volume 0.2 | slot w0 s13 #36 2 oak_log | entity_data E1 [8=1 oak_log] | remove [E1]",
        ),
        plank: Expect::Is(
            "slot w0 s12 #36 2 oak_log | sound 915 source 7 at (4, -480, 4) volume 0.2 | recipe_book_add [1012:3]",
        ),
        why: WHY_GIVE_REUNLOCK,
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
        label: "rcon: give Alpha minecraft:oak_log 3 answer",
        paper: Expect::Is("Gave 3 [Oak Log] to Alpha"),
        plank: Expect::Is("Gave 3 [block.minecraft.oak_log] to Alpha"),
        why: WHY_RCON_ITEM_NAMES,
    },
    Known {
        label: "rcon: give Alpha minecraft:oak_log 3 @Alpha",
        paper: Expect::Is(
            "add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=1 oak_log] | sound 915 source 7 at (4, -480, 4) volume 0.2 | recipe_book_add [171:3 1019:3] | slot w0 s5 #36 3 oak_log | entity_data E1 [8=1 oak_log] | remove [E1]",
        ),
        plank: Expect::Is(
            "slot w0 s5 #36 3 oak_log | sound 915 source 7 at (4, -480, 4) volume 0.2 | recipe_book_add [171:3 1019:3]",
        ),
        why: WHY_GIVE,
    },
    Known {
        label: "table: planks into 21 @Alpha",
        paper: Expect::Is(
            "recipe_book_add [48:3 1006:3 1008:3 1009:3 1010:3 1013:3 1015:3 1016:3 1017:3 1018:3] | slot w1 s13 #21 4 oak_planks",
        ),
        plank: Expect::Is(
            "slot w1 s13 #21 4 oak_planks | recipe_book_add [48:3 1006:3 1008:3 1009:3 1010:3 1013:3 1015:3 1016:3 1017:3 1018:3]",
        ),
        why: WHY_UNLOCK_ORDER,
    },
    Known {
        label: "table: throw one craft from the result @Alpha",
        paper: Expect::Is(
            "slot w1 s22 #0 1 oak_button | slot w1 s23 #0 - | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=4 stick] | content w1 s24 n46 [21=10 oak_planks] carried - | slot w0 s9 #45 - | entity_data E1 [8=4 stick] | take E1 by Alpha amount 4 | recipe_book_add [166:3 796:3 1715:3 1716:3 1717:3 1718:3 1719:3 1720:3] | slot w1 s25 #37 4 stick | remove [E1]",
        ),
        plank: Expect::Is(
            "slot w1 s22 #0 1 oak_button | slot w1 s23 #0 - | content w1 s24 n46 [21=10 oak_planks] carried - | slot w0 s9 #45 - | add_entity E1 type 72 at (0.50, -58.68, 0.50) | entity_data E1 [8=4 stick] | entity_data E1 [8=4 stick] | take E1 by Alpha amount 4 | slot w1 s25 #37 4 stick | recipe_book_add [166:3 796:3 1715:3 1716:3 1717:3 1718:3 1719:3 1720:3] | remove [E1]",
        ),
        why: WHY_THROW_RESULT,
    },
    Known {
        label: "limited: take logs @Alpha",
        paper: Expect::Is("slot w0 s14 #36 - | cursor 2 oak_log"),
        plank: Expect::Is("slot w0 s13 #36 - | cursor 2 oak_log"),
        why: WHY_LIMITED,
    },
    Known {
        label: "limited: one log into the grid @Alpha",
        paper: Expect::Is("slot w0 s15 #0 - | slot w0 s16 #1 1 oak_log | cursor 1 oak_log"),
        plank: Expect::Is(
            "slot w0 s14 #0 4 oak_planks | slot w0 s15 #1 1 oak_log | cursor 1 oak_log",
        ),
        why: WHY_LIMITED,
    },
    Known {
        label: "limited: logs back @Alpha",
        paper: Expect::Is("slot w0 s17 #36 1 oak_log"),
        plank: Expect::Is("slot w0 s16 #36 1 oak_log"),
        why: WHY_LIMITED,
    },
    Known {
        label: "limited: close @Alpha",
        paper: Expect::Is("inventory #0 2 oak_log | slot w0 s18 #1 - | slot w0 s19 #36 2 oak_log"),
        plank: Expect::Is(
            "inventory #0 2 oak_log | slot w0 s17 #0 - | slot w0 s18 #1 - | slot w0 s19 #36 2 oak_log",
        ),
        why: WHY_LIMITED,
    },
    Known {
        label: "inventory: place planks @Alpha",
        paper: Expect::Is(
            "slot w0 s23 #0 - | slot w0 s24 #0 - | slot w0 s25 #0 - | slot w0 s26 #0 - | slot w0 s27 #0 4 oak_planks | slot w0 s28 #1 1 oak_log | slot w0 s29 #36 2 oak_log",
        ),
        plank: Expect::Is(
            "slot w0 s22 #0 4 oak_planks | slot w0 s23 #1 1 oak_log | slot w0 s24 #36 2 oak_log",
        ),
        why: WHY_GRID_PLACE,
    },
    Known {
        label: "inventory: take the result @Alpha",
        paper: Expect::Is(
            "slot w0 s30 #0 - | content w0 s31 n46 [36=2 oak_log] carried 4 oak_planks | slot w0 s32 #45 - | cursor 4 oak_planks",
        ),
        plank: Expect::Is(
            "slot w0 s25 #0 - | content w0 s26 n46 [36=2 oak_log] carried 4 oak_planks | slot w0 s27 #45 - | cursor 4 oak_planks",
        ),
        why: WHY_GRID_STATE,
    },
    Known {
        label: "inventory: planks into 20 @Alpha",
        paper: Expect::Is("slot w0 s33 #20 4 oak_planks"),
        plank: Expect::Is("slot w0 s28 #20 4 oak_planks"),
        why: WHY_GRID_STATE,
    },
    Known {
        label: "inventory: place planks with shift @Alpha",
        paper: Expect::Is(
            "slot w0 s34 #0 - | slot w0 s35 #0 - | slot w0 s36 #0 - | slot w0 s37 #0 - | slot w0 s38 #0 4 oak_planks | slot w0 s39 #1 2 oak_log | slot w0 s40 #36 -",
        ),
        plank: Expect::Is(
            "slot w0 s29 #0 4 oak_planks | slot w0 s30 #1 2 oak_log | slot w0 s31 #36 -",
        ),
        why: WHY_GRID_PLACE,
    },
    Known {
        label: "inventory: close with logs in the grid @Alpha",
        paper: Expect::Is(
            "inventory #0 2 oak_log | slot w0 s41 #0 - | slot w0 s42 #1 - | slot w0 s43 #36 2 oak_log",
        ),
        plank: Expect::Is(
            "inventory #0 2 oak_log | slot w0 s32 #0 - | slot w0 s33 #1 - | slot w0 s34 #36 2 oak_log",
        ),
        why: WHY_GRID_STATE,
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
    Known {
        label: "update_advancements packets after the last join",
        paper: Expect::Is("1"),
        plank: Expect::Is("0"),
        why: WHY_ADVANCEMENTS,
    },
];

/// `/clear` and the 2x2 result.
const WHY_CLEAR_RESULT: &str = "After /clear Paper also resends window 0's crafting result \
    slot (empty), Plank does not, so the later window-0 state ids are one behind on Plank. \
    Not deliberate: left for the lead (/clear and the 2x2 grid)";
/// `/give` after `/recipe take`.
const WHY_GIVE_REUNLOCK: &str = "/give spawns no fake pickup item on Plank (M7 W3 known \
    difference); and Plank unlocks the oak planks recipe taken with /recipe take again on \
    this inventory change (recipe_book_add), Paper does not (see WHY_LIMITED)";
/// Paper's asynchronous command tree.
const WHY_COMMANDS_ASYNC: &str = "Paper builds and sends the command tree asynchronously, \
    after the join packets listed here; Plank sends commands where vanilla does, right after \
    the permission level (the M6 commands suite pins the same Paper behaviour)";
/// Item names in console feedback.
const WHY_RCON_ITEM_NAMES: &str = "Plank's console and RCON feedback show raw translation \
    keys for item names (M7 W3-U known difference)";
/// `/give` and unlocks.
const WHY_GIVE: &str = "/give spawns no fake pickup item on Plank (Paper: add_entity, data \
    and remove of the fake item; M7 W3 known difference); and Plank sends the unlocks of an \
    inventory change at the end of the tick, after the slot update, where Paper's unlock runs \
    inside the slot broadcast, before it (M7 W4-N known difference)";
/// Unlocks at the end of the tick.
const WHY_UNLOCK_ORDER: &str = "Plank sends the unlocks of an inventory change at the end of \
    the tick, after the slot update; Paper's run inside the slot broadcast, before it (M7 W4-N \
    known difference)";
/// Throwing from the result.
const WHY_THROW_RESULT: &str = "Paper spawns the thrown craft during the click, before the \
    full resend; Plank at the next broadcast (not deliberate, see WHY_DROP_ORDER in \
    differential_inventory.rs); and the unlocks of the pickup come after the slot update on \
    Plank (WHY_UNLOCK_ORDER)";
/// `limited_crafting` after `/recipe take`.
const WHY_LIMITED: &str = "After /recipe take, Paper's recipe advancement stays done, so the \
    taken recipe is not unlocked again and limited_crafting leaves the result empty; Plank \
    keeps no advancement progress (D30) and unlocks the recipe again on the next inventory \
    change, so the grid crafts (one more result update, which also shifts the state ids). \
    Not deliberate: left for the lead (unlock evaluator)";
/// Recipe-book placement in the 2x2 grid.
const WHY_GRID_PLACE: &str = "In the 2x2 grid Paper sends one container_set_slot for the \
    result per grid slot it clears before placing (the inventory menu has no placingRecipe \
    guard, unlike the crafting table); Plank sends none, so its window-0 state ids fall \
    behind by 4 per placement. Not deliberate: left for the lead (recipe-book placement in \
    window 0)";
/// The state ids after a 2x2 placement.
const WHY_GRID_STATE: &str = "Window-0 state ids behind by the result updates of \
    WHY_GRID_PLACE (and by one from WHY_LIMITED)";
/// Advancements.
const WHY_ADVANCEMENTS: &str = "Plank writes no advancement progress and sends no \
    update_advancements (D30, known difference \"Advancements\"); Paper sends one after the \
    join";

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn recipes_differential() {
    log_to_stdout();
    let plank = {
        let server = Server::plank_new().unwrap();
        server.prepare().unwrap();
        runtime().block_on(recipes_report(&server))
    };
    let paper = {
        let world = tempfile::tempdir().unwrap();
        let server = Server::paper(&world.path().join("new")).unwrap();
        server.prepare().unwrap();
        runtime().block_on(recipes_report(&server))
    };
    assert_rows("recipes_differential", &rows(&paper, &plank), KNOWN_RECIPES);
}
