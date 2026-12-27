//! Every block of the registry broken by a survival player, on a throwaway Paper and an
//! in-process Plank running the same script ([`every_block_broken_26_3`],
//! [`every_block_broken_26_4`]; each mode on its own, one server of each).
//!
//! The game is frozen (`tick freeze`), so nothing falls, flows, ticks or merges, and every
//! wait is for the server's `block_changed_ack`. Blocks stand in a grid around Alpha, who
//! has haste, a huge `block_break_speed` and a long reach, so one START breaks anything that
//! can be broken. A block with an item is placed by Alpha from that item (a wall variant
//! from the standing item against a side face); where Paper's player placement does not
//! leave the block, and for blocks without an item and the extra states, `setblock` builds
//! it. Every case is broken by hand, with its `mineable` tool, with that tool (else a
//! pickaxe) with Silk Touch, and with shears.
//!
//! Rows are whether the block is gone and every item entity of its cell (id, count,
//! components, canonical SNBT), plus on the first round how it was placed, its block entity
//! data and its tool. Rows must be equal. **Chance**: loot tables draw from random sequences
//! seeded by the world seed, and both fresh worlds break the same blocks in the same order,
//! so chance drops are compared exactly, not by range; blocks whose drops are drawn are
//! broken [`REPEATS`] more times by hand, so that the rare outcomes occur.
//!
//! Every block of the registry is either compared or named in [`SKIPPED`]. The few known
//! differences are listed with both values in [`PINNED`].
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_every_block::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use plank_data::GameVersion;
use plank_protocol::Decode;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{BlockChangedAck, InteractionHand};
use plank_testkit::client::{LoginOptions, Session};
use plank_testkit::harness::{TempWorld, ensure_paper};
use plank_testkit::interaction::face_centre;
use plank_testkit::paper::{PaperProps, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, is_cut};
use plank_types::BlockPos;

use crate::differential_26_4::{start_paper_26_4, start_plank_26_4};
use crate::differential_drops::{canonical_snbt, start_plank_26_3};

/// Blocks no player can break, with the reason.
const SKIPPED: [(&str, &str); 7] = [
    ("air", "nothing there"),
    ("cave_air", "nothing there"),
    ("void_air", "nothing there"),
    ("water", "a fluid has no outline to dig"),
    ("lava", "a fluid has no outline to dig"),
    ("bubble_column", "a fluid has no outline to dig"),
    (
        "dragon_egg",
        "a left click teleports it to a place drawn at random",
    ),
];

/// A row where Plank differs from Paper (docs/known-differences.md), with both values. A
/// change on either side, or a pinned row that is missing or equal, fails.
struct Pin {
    label: &'static str,
    paper: &'static str,
    plank: &'static str,
    why: &'static str,
}

const PINNED: [Pin; 8] = [
    Pin {
        label: "hand decorated_pot[cracked=false]",
        paper: "command gone | {components:{\"minecraft:pot_decorations\":{}},count:1,id:\"minecraft:decorated_pot\"} | tool Some(\"pickaxe\"), data id=\"minecraft:decorated_pot\" components={}",
        plank: "command gone | {count:1,id:\"minecraft:decorated_pot\"} | tool Some(\"pickaxe\"), data id=\"minecraft:decorated_pot\" components={}",
        why: "A pot set by command has no decorations: Paper's drop says so, Plank drops a plain pot.",
    },
    Pin {
        label: "silk decorated_pot[cracked=false]",
        paper: "command gone | {components:{\"minecraft:pot_decorations\":{}},count:1,id:\"minecraft:decorated_pot\"}",
        plank: "command gone | {count:1,id:\"minecraft:decorated_pot\"}",
        why: "A pot set by command has no decorations: Paper's drop says so, Plank drops a plain pot.",
    },
    Pin {
        label: "shears decorated_pot[cracked=false]",
        paper: "command gone | {components:{\"minecraft:pot_decorations\":{}},count:1,id:\"minecraft:decorated_pot\"}",
        plank: "command gone | {count:1,id:\"minecraft:decorated_pot\"}",
        why: "A pot set by command has no decorations: Paper's drop says so, Plank drops a plain pot.",
    },
    Pin {
        label: "hand spawner",
        paper: "player gone | nothing | tool Some(\"pickaxe\"), data id=\"minecraft:mob_spawner\" components={} SpawnPotentials=[] Delay=20s MinSpawnDelay=200s MaxSpawnDelay=800s SpawnCount=4s MaxNearbyEntities=6s RequiredPlayerRange=16s SpawnRange=4s",
        plank: "player gone | nothing | tool Some(\"pickaxe\"), data id=\"minecraft:mob_spawner\" components={} SpawnPotentials=[{data:{entity:{}},weight:1}] Delay=20s MinSpawnDelay=200s MaxSpawnDelay=800s SpawnCount=4s MaxNearbyEntities=6s RequiredPlayerRange=16s SpawnRange=4s",
        why: "Before the first tick of a placed spawner Paper's list is empty, Plank's has one entry.",
    },
    Pin {
        label: "hand sculk_sensor",
        paper: "player gone | nothing | tool Some(\"hoe\"), data id=\"minecraft:sculk_sensor\" components={} listener.selector.tick=<n>L listener.selector.event.game_event=\"minecraft:block_place\" listener.event_delay=0 last_vibration_frequency=0",
        plank: "player gone | nothing | tool Some(\"hoe\"), data id=\"minecraft:sculk_sensor\" components={} listener.selector.tick=-1L listener.event_delay=0 last_vibration_frequency=0",
        why: "Frozen game only: Paper's sensor already holds a nearby placement. Running, both hear it.",
    },
    Pin {
        label: "hand calibrated_sculk_sensor",
        paper: "player gone | nothing | tool Some(\"hoe\"), data id=\"minecraft:calibrated_sculk_sensor\" components={} listener.selector.tick=<n>L listener.selector.event.game_event=\"minecraft:block_place\" listener.event_delay=0 last_vibration_frequency=0",
        plank: "player gone | nothing | tool Some(\"hoe\"), data id=\"minecraft:calibrated_sculk_sensor\" components={} listener.selector.tick=-1L listener.event_delay=0 last_vibration_frequency=0",
        why: "Frozen game only: Paper's sensor already holds a nearby placement. Running, both hear it.",
    },
    Pin {
        label: "hand test_block",
        paper: "command stays | nothing | tool None, data id=\"minecraft:test_block\" components={} mode=\"start\" powered=0b",
        plank: "command stays | nothing | tool None, data id=\"minecraft:test_block\" components={} mode=\"fail\" powered=0b",
        why: "A test block set by command stores another mode.",
    },
    Pin {
        label: "hand moving_piston",
        // Nothing follows `data` where there is no block entity.
        paper: "command stays | nothing | tool None, data ",
        plank: "command stays | nothing | tool None, data id=\"minecraft:piston\" components={} facing=0b progress=0.0f extending=0b source=0b blockState=\"minecraft:air\"",
        why: "A moving piston set by command gets a block entity in Plank only.",
    },
];

/// `value` without the game time of a sensor's vibration candidate, which differs from run
/// to run. A sensor without a candidate (`-1`) stays as it is.
fn without_tick(value: &str) -> String {
    const KEY: &str = "listener.selector.tick=";
    let Some((head, tail)) = value.split_once(KEY) else {
        return value.to_owned();
    };
    let rest = tail.trim_start_matches(|c: char| c.is_ascii_digit());
    if rest.len() == tail.len() {
        return value.to_owned();
    }
    format!("{head}{KEY}<n>{rest}")
}

#[test]
fn only_a_candidate_s_game_time_is_masked() {
    assert_eq!(
        without_tick("a listener.selector.tick=242L b=3"),
        "a listener.selector.tick=<n>L b=3"
    );
    assert_eq!(
        without_tick("listener.selector.tick=-1L"),
        "listener.selector.tick=-1L"
    );
}

/// Every row must be equal, or be a pinned one showing exactly both pinned values.
fn compare_rows(paper: &[(String, String)], plank: &BTreeMap<&str, &str>) -> Vec<String> {
    let mut failures = Vec::new();
    let mut pinned = BTreeSet::new();
    for (label, paper_value) in paper {
        let plank_value = plank.get(label.as_str()).copied().unwrap_or("-");
        if let Some(pin) = PINNED.iter().find(|pin| pin.label == label) {
            pinned.insert(pin.label);
            if without_tick(paper_value) != pin.paper || plank_value != pin.plank {
                failures.push(format!(
                    "PINNED DIFFERENCE CHANGED {label} ({})\n  Paper: {paper_value}\n  Plank: {plank_value}",
                    pin.why
                ));
            }
        } else if paper_value != plank_value {
            failures.push(format!(
                "DIFFERENT {label}\n  Paper: {paper_value}\n  Plank: {plank_value}"
            ));
        }
    }
    for pin in &PINNED {
        if !pinned.contains(pin.label) {
            failures.push(format!("PINNED DIFFERENCE WITHOUT A ROW {}", pin.label));
        }
    }
    failures
}

/// Further hand breaks of a block whose drops are drawn.
const REPEATS: usize = 12;

/// Cells per side of the grid; the middle one is Alpha's.
const SIDE: i32 = 7;
const SPACING: i32 = 5;
const Y: i32 = -40;
/// Where Alpha stands (the middle cell).
const MIDDLE: i32 = 2 + 3 * SPACING;

const FACE_DOWN: u8 = 0;
const FACE_UP: u8 = 1;
const FACE_SOUTH: u8 = 3;

/// The item entity being read.
const READ: &str = "@e[type=minecraft:item,tag=read,limit=1]";

/// The block entity keys read one by one when the whole answer is cut short.
const DATA_KEYS: [&str; 65] = [
    "id",
    "components",
    "Items",
    "item",
    "sherds.back",
    "sherds.left",
    "sherds.right",
    "sherds.front",
    "CustomName",
    "custom_name",
    "patterns",
    "profile",
    "note_block_sound",
    "front_text.messages",
    "front_text.color",
    "front_text.has_glowing_text",
    "back_text.messages",
    "back_text.color",
    "back_text.has_glowing_text",
    "is_waxed",
    "bees",
    "cooking_time_spent",
    "cooking_total_time",
    "lit_time_remaining",
    "lit_total_time",
    "speed_multiplier",
    "\"Paper.CookSpeedMultiplier\"",
    "\"Paper.Range\"",
    "RecipesUsed",
    "brewing_stand",
    "BrewTime",
    "TotalBrewTime",
    "Fuel",
    "SpawnData",
    "SpawnPotentials",
    "Delay",
    "MinSpawnDelay",
    "MaxSpawnDelay",
    "SpawnCount",
    "MaxNearbyEntities",
    "RequiredPlayerRange",
    "SpawnRange",
    "TransferCooldown",
    "listener.selector.tick",
    "listener.selector.event.game_event",
    "listener.event_delay",
    "last_vibration_frequency",
    "mode",
    "powered",
    "auto",
    "Command",
    "LootTable",
    "last_interacted_slot",
    "align_items_to_bottom",
    "OutputSignal",
    "Levels",
    "CookingTimes",
    "CookingTotalTimes",
    "StopCooking",
    "countdown",
    "facing",
    "progress",
    "extending",
    "source",
    "blockState",
];

/// How a block gets into its cell.
#[derive(Debug, Clone)]
struct Case {
    /// The row's name: the block, with its state for an extra case.
    name: String,
    block: String,
    /// The item Alpha places it from.
    item: Option<String>,
    /// The face of the neighbour Alpha clicks: up of the floor, down of a ceiling, south of
    /// a wall.
    face: u8,
    /// The block below.
    floor: &'static str,
    /// The `setblock` commands' states, relative to the cell: `(dx, dy, dz, state)`.
    build: Vec<(i32, i32, i32, String)>,
}

fn floor_of(block: &str) -> &'static str {
    match block {
        "wheat" | "carrots" | "potatoes" | "beetroots" | "torchflower_crop" | "pitcher_crop"
        | "melon_stem" | "pumpkin_stem" => "farmland",
        "nether_wart" | "soul_fire" => "soul_sand",
        "cactus" | "dead_bush" | "short_dry_grass" | "tall_dry_grass" | "cactus_flower" => "sand",
        "crimson_fungus" | "warped_fungus" | "crimson_roots" | "warped_roots"
        | "nether_sprouts" => "crimson_nylium",
        "chorus_flower" | "chorus_plant" => "end_stone",
        "brown_mushroom" | "red_mushroom" => "mycelium",
        _ if block.ends_with("sapling")
            || block.ends_with("tulip")
            || block.ends_with("_bush")
            || block.ends_with("grass")
            || block.ends_with("fern")
            || [
                "dandelion",
                "golden_dandelion",
                "poppy",
                "blue_orchid",
                "allium",
                "azure_bluet",
                "oxeye_daisy",
                "cornflower",
                "lily_of_the_valley",
                "wither_rose",
                "torchflower",
                "sunflower",
                "lilac",
                "peony",
                "pitcher_plant",
                "bamboo",
                "azalea",
                "flowering_azalea",
                "big_dripleaf",
                "pink_petals",
                "wildflowers",
                "mangrove_propagule",
                "firefly_bush",
                "bush",
                "red_shrub",
                "open_eyeblossom",
                "closed_eyeblossom",
            ]
            .contains(&block) =>
        {
            "grass_block"
        }
        _ => "stone",
    }
}

/// The item whose use places `block`, if `items` has one.
fn item_of(block: &str, items: &BTreeSet<String>) -> Option<String> {
    let alias = match block {
        "wheat" => Some("wheat_seeds"),
        "beetroots" => Some("beetroot_seeds"),
        "carrots" => Some("carrot"),
        "potatoes" => Some("potato"),
        "melon_stem" => Some("melon_seeds"),
        "pumpkin_stem" => Some("pumpkin_seeds"),
        "torchflower_crop" => Some("torchflower_seeds"),
        "pitcher_crop" => Some("pitcher_pod"),
        "sweet_berry_bush" => Some("sweet_berries"),
        "cave_vines" => Some("glow_berries"),
        "cocoa" => Some("cocoa_beans"),
        "redstone_wire" => Some("redstone"),
        "tripwire" => Some("string"),
        "powder_snow" => Some("powder_snow_bucket"),
        _ => None,
    };
    // A block with "wall" in its own name keeps it. An alias comes first: there is a wheat
    // item too, which places nothing.
    alias
        .map(str::to_owned)
        .into_iter()
        .chain([block.to_owned(), block.replacen("wall_", "", 1)])
        .find(|name| items.contains(name))
}

fn is_wall_variant(block: &str, item: Option<&String>) -> bool {
    block.contains("wall_") && item.is_some_and(|item| item != block)
}

fn case(block: &str, items: &BTreeSet<String>) -> Case {
    let item = item_of(block, items);
    let wall = is_wall_variant(block, item.as_ref());
    let ceiling = !wall
        && (block.ends_with("_hanging_sign")
            || [
                "spore_blossom",
                "hanging_roots",
                "pale_hanging_moss",
                "weeping_vines",
                "cave_vines",
            ]
            .contains(&block));
    let face = if wall || block == "cocoa" {
        FACE_SOUTH
    } else if ceiling {
        FACE_DOWN
    } else {
        FACE_UP
    };
    let mut build = vec![(
        0,
        0,
        0,
        if wall {
            format!("{block}[facing=south]")
        } else {
            block.to_owned()
        },
    )];
    if face == FACE_SOUTH {
        let support = if block == "cocoa" {
            "jungle_log"
        } else {
            "stone"
        };
        build.insert(0, (0, 0, -1, support.to_owned()));
    }
    if face == FACE_DOWN {
        build.insert(0, (0, 1, 0, "stone".to_owned()));
    }
    grow(block, &mut build);
    Case {
        name: block.to_owned(),
        block: block.to_owned(),
        item,
        face,
        floor: floor_of(block),
        build,
    }
}

/// The stem of a growing plant turns into its tip unless the tip is there: build the tip
/// first, and the ceiling a hanging plant hangs from.
fn grow(block: &str, build: &mut Vec<(i32, i32, i32, String)>) {
    let (dy, tip) = match block {
        "kelp_plant" => (1, "kelp"),
        "twisting_vines_plant" => (1, "twisting_vines"),
        "weeping_vines_plant" => (-1, "weeping_vines"),
        "cave_vines_plant" => (-1, "cave_vines"),
        _ => return,
    };
    build.insert(0, (0, dy, 0, tip.to_owned()));
    if dy < 0 {
        build.insert(0, (0, 1, 0, "stone".to_owned()));
    }
}

/// A state the drops depend on, built by command.
fn state_case(block: &str, state: &str) -> Case {
    let mut build = vec![(0, 0, 0, format!("{block}[{state}]"))];
    if block == "cocoa" {
        build.insert(0, (0, 0, -1, "jungle_log".to_owned()));
    }
    grow(block, &mut build);
    Case {
        name: format!("{block}[{state}]"),
        block: block.to_owned(),
        item: None,
        face: FACE_UP,
        floor: floor_of(block),
        build,
    }
}

/// The other half of a two-block thing; the player breaks the one in the cell.
fn half_case(block: &str, label: &str, other: (i32, i32, &str), this: &str) -> Case {
    let (dy, dz, other_state) = other;
    let mut build = vec![
        (0, dy, dz, format!("{block}[{other_state}]")),
        (0, 0, 0, format!("{block}[{this}]")),
    ];
    if dy < 0 {
        build.insert(0, (0, dy - 1, dz, floor_of(block).to_owned()));
    }
    Case {
        name: format!("{block}[{label}]"),
        block: block.to_owned(),
        item: None,
        face: FACE_UP,
        floor: floor_of(block),
        build,
    }
}

fn cases(blocks: &[String], items: &BTreeSet<String>) -> Vec<Case> {
    let mut out: Vec<Case> = blocks
        .iter()
        .filter(|block| SKIPPED.iter().all(|(skipped, _)| skipped != block))
        .map(|block| case(block, items))
        .collect();
    for (block, state) in [
        ("wheat", "age=7"),
        ("carrots", "age=7"),
        ("potatoes", "age=7"),
        ("beetroots", "age=3"),
        ("nether_wart", "age=3"),
        ("cocoa", "age=2"),
        ("sweet_berry_bush", "age=3"),
        ("torchflower_crop", "age=1"),
        ("pitcher_crop", "age=4"),
        ("cave_vines", "berries=true"),
        ("cave_vines_plant", "berries=true"),
        ("snow", "layers=8"),
        ("sea_pickle", "pickles=4"),
        ("turtle_egg", "eggs=4"),
        ("candle", "candles=4"),
        ("pink_petals", "flower_amount=4"),
        ("wildflowers", "flower_amount=4"),
        ("leaf_litter", "segment_amount=4"),
        ("beehive", "honey_level=5"),
        ("bee_nest", "honey_level=5"),
        // A pot without an item behind it.
        ("decorated_pot", "cracked=false"),
    ] {
        out.push(state_case(block, state));
    }
    // A pot made of sherds, placed from its item.
    let mut sherds = case("decorated_pot", items);
    "decorated_pot[sherds]".clone_into(&mut sherds.name);
    sherds.item = Some(
        "decorated_pot[minecraft:pot_decorations={back:{id:\"minecraft:angler_pottery_sherd\"},front:{id:\"minecraft:brick\"}}]"
            .to_owned(),
    );
    out.push(sherds);
    for block in blocks {
        if block.ends_with("_slab") {
            out.push(state_case(block, "type=double"));
        }
        if block.ends_with("_door") {
            out.push(half_case(
                block,
                "upper",
                (-1, 0, "half=lower"),
                "half=upper",
            ));
        }
        if block.ends_with("_bed") {
            out.push(half_case(
                block,
                "head",
                (0, 1, "part=foot,facing=north"),
                "part=head,facing=north",
            ));
        }
    }
    for block in [
        "tall_grass",
        "large_fern",
        "sunflower",
        "lilac",
        "rose_bush",
        "peony",
        "pitcher_plant",
    ] {
        out.push(half_case(
            block,
            "upper",
            (-1, 0, "half=lower"),
            "half=upper",
        ));
    }
    out
}

/// Whether the loot table draws: ores, leaves, plants and crops.
fn drawn(case: &Case) -> bool {
    let b = case.block.as_str();
    b.ends_with("_ore")
        || b.ends_with("leaves")
        || [
            "gravel",
            "glowstone",
            "sea_lantern",
            "melon",
            "gilded_blackstone",
            "short_grass",
            "fern",
            "tall_grass",
            "large_fern",
            "dead_bush",
            "bush",
            "cocoa",
            "wheat",
            "carrots",
            "potatoes",
            "beetroots",
            "nether_wart",
            "sweet_berry_bush",
            "twisting_vines",
            "twisting_vines_plant",
            "weeping_vines",
            "weeping_vines_plant",
        ]
        .contains(&b)
}

/// The block clicked to place into a cell, relative to it: `(dy, dz)`.
fn clicked(face: u8) -> (i32, i32) {
    match face {
        FACE_SOUTH => (0, -1),
        FACE_DOWN => (1, 0),
        _ => (-1, 0),
    }
}

/// One server, its player and the rows.
struct Rig {
    rcon: Rcon,
    alpha: Session,
    rows: Vec<(String, String)>,
    /// Each case's `mineable` tool type, found in the first round.
    tools: Vec<Option<&'static str>>,
}

/// The corner of cell `i` of a batch; the middle cell is left to Alpha.
fn cell(i: usize) -> (i32, i32) {
    let middle = usize::try_from(SIDE * SIDE / 2).unwrap();
    let i = i32::try_from(if i >= middle { i + 1 } else { i }).unwrap();
    (2 + SPACING * (i % SIDE), 2 + SPACING * (i / SIDE))
}

fn batch_size() -> usize {
    usize::try_from(SIDE * SIDE - 1).unwrap()
}

impl Rig {
    fn cmd(&mut self, command: &str) -> String {
        self.rcon
            .command(command)
            .unwrap_or_else(|e| panic!("{command}: {e:#}"))
    }

    /// An answer that may be cut short, in canonical form.
    fn raw(&mut self, command: &str) -> String {
        self.rcon
            .command_cut_ok(command)
            .unwrap_or_else(|e| panic!("{command}: {e:#}"))
    }

    async fn pump(&mut self, millis: u64) {
        self.alpha
            .pump_for(Duration::from_millis(millis))
            .await
            .unwrap();
    }

    /// Waits until the server acknowledged prediction `sequence`, sent after packet `from`
    /// of the trace.
    async fn acked(&mut self, mut from: usize, sequence: i32) {
        let done = self
            .alpha
            .pump_until(Duration::from_secs(60), &mut |t| {
                let found = t.packets.get(from..).unwrap_or_default().iter().any(|p| {
                    p.id == cb::BLOCK_CHANGED_ACK
                        && BlockChangedAck::decode(&mut p.body.as_slice())
                            .is_ok_and(|ack| ack.sequence.0 >= sequence)
                });
                from = t.packets.len();
                found
            })
            .await
            .unwrap();
        assert!(done, "no block_changed_ack {sequence}");
    }

    /// Puts `item` into Alpha's hand, emptying it first: a stack a failed use left there
    /// must not stay. A server that still holds something else is reported.
    fn hold(&mut self, item: &str) {
        let replace = "item replace entity Alpha weapon.mainhand with";
        self.cmd(&format!("{replace} minecraft:air"));
        if item == "minecraft:air" {
            return;
        }
        let answer = self.cmd(&format!("{replace} {item}"));
        let id = item.split('[').next().unwrap_or(item);
        let held = self.raw("data get entity Alpha SelectedItem");
        if !held.contains(&format!("\"{id}\"")) {
            println!("{item}: answered {answer:?}, but the hand holds {held:?}");
        }
    }

    fn holds(&mut self, x: i32, z: i32, block: &str) -> bool {
        self.cmd(&format!("execute if block {x} {Y} {z} minecraft:{block}"))
            .contains("passed")
    }

    fn setblocks(&mut self, x: i32, z: i32, case: &Case) {
        for (dx, dy, dz, state) in &case.build {
            self.cmd(&format!(
                "setblock {} {} {} minecraft:{state}",
                x + dx,
                Y + dy,
                z + dz
            ));
        }
    }

    /// Empties the grid and builds `batch`; returns how each block got there.
    async fn build(&mut self, batch: &[&Case]) -> Vec<&'static str> {
        self.cmd(&format!("fill -1 {Y} -1 35 {} 35 minecraft:air", Y + 2));
        self.cmd(&format!(
            "fill -1 {} -1 35 {} 35 minecraft:stone",
            Y - 2,
            Y - 1
        ));
        // Clearing takes supports from the blocks before, whose drops may come only at the end
        // of a server tick. The game time is frozen, so wait out a few ticks of real time.
        self.pump(150).await;
        self.cmd("kill @e[type=minecraft:item]");
        for (i, case) in batch.iter().enumerate() {
            let (x, z) = cell(i);
            if case.floor != "stone" {
                self.cmd(&format!(
                    "setblock {x} {} {z} minecraft:{}",
                    Y - 1,
                    case.floor
                ));
            }
            let Some(item) = &case.item else { continue };
            // The neighbour clicked, and what it is made of.
            let (dy, dz) = clicked(case.face);
            if let Some((.., support)) = case.build.iter().find(|(_, y, z, _)| (*y, *z) == (dy, dz))
            {
                self.cmd(&format!(
                    "setblock {x} {} {} minecraft:{support}",
                    Y + dy,
                    z + dz
                ));
            }
            self.hold(&format!("minecraft:{item}"));
            let (from, sent) = (self.alpha.mark(), Instant::now());
            let sequence = self
                .alpha
                .use_item_on(
                    InteractionHand::MainHand,
                    BlockPos::new(x, Y + dy, z + dz),
                    case.face,
                    face_centre(case.face),
                )
                .await
                .unwrap();
            // The server handles the use on its next tick; the next item must not get there
            // first.
            self.acked(from, sequence).await;
            // Paper drops uses that come faster than nine in 300 ms.
            if let Some(rest) = Duration::from_millis(40).checked_sub(sent.elapsed()) {
                self.alpha.pump_for(rest).await.unwrap();
            }
        }
        let mut how = Vec::new();
        for (i, case) in batch.iter().enumerate() {
            let (x, z) = cell(i);
            if case.item.is_some() && self.holds(x, z, &case.block) {
                how.push("player");
            } else {
                self.setblocks(x, z, case);
                let there = self.holds(x, z, &case.block);
                how.push(if there { "command" } else { "not placed" });
            }
        }
        self.pump(10).await;
        how
    }

    /// The value at `path` of the tagged item's stack.
    fn part(&mut self, path: &str) -> Option<String> {
        let out = self.cmd(&format!("data get entity {READ} Item{path}"));
        let (_, value) = out.split_once("has the following entity data: ")?;
        Some(canonical_snbt(&mut value.chars().peekable()))
    }

    /// The tagged item's stack; one too long for one answer is read in parts.
    fn stack(&mut self) -> String {
        let whole = self.raw(&format!("data get entity {READ} Item"));
        if !is_cut(&whole) {
            let (_, value) = whole
                .split_once("has the following entity data: ")
                .expect("an item's stack");
            return canonical_snbt(&mut value.chars().peekable());
        }
        let mut parts = Vec::new();
        for component in [
            "banner_patterns",
            "pot_decorations",
            "profile",
            "bees",
            "container",
            "custom_name",
            "item_name",
            "tooltip_display",
            "rarity",
            "block_state",
        ] {
            let path = format!(".components.\"minecraft:{component}\"");
            let cut = self.raw(&format!("data get entity {READ} Item{path}"));
            let Some((_, value)) = cut.split_once("has the following entity data: ") else {
                continue;
            };
            parts.push(format!(
                "{component}={}",
                canonical_snbt(&mut value.chars().peekable())
            ));
            self.cmd(&format!("data remove entity {READ} Item{path}"));
        }
        parts.push(self.part("").expect("an item's stack"));
        parts.join(" ")
    }

    /// The block entity data at the cell, or nothing. An answer cut short is read key by
    /// key over [`DATA_KEYS`], as the order of the part shown says nothing.
    fn block_data(&mut self, x: i32, z: i32) -> String {
        let get = format!("data get block {x} {Y} {z}");
        let whole = self.raw(&get);
        let Some((_, value)) = whole.split_once("has the following block data: ") else {
            return String::new();
        };
        if !is_cut(&whole) {
            return canonical_snbt(&mut value.chars().peekable());
        }
        let mut parts = Vec::new();
        for key in DATA_KEYS {
            let out = self.raw(&format!("{get} {key}"));
            if let Some((_, value)) = out.split_once("has the following block data: ") {
                let value = if is_cut(&out) {
                    "cut".to_owned()
                } else {
                    canonical_snbt(&mut value.chars().peekable())
                };
                parts.push(format!("{key}={value}"));
            }
        }
        parts.join(" ")
    }

    /// Every item entity by the cell it lies in; removes them and every other entity.
    fn harvest(&mut self, cells: usize) -> (Vec<Vec<String>>, Vec<String>) {
        let mut found = vec![Vec::new(); cells];
        let mut strays = Vec::new();
        let mut read = 0;
        while self
            .cmd("execute if entity @e[type=minecraft:item]")
            .contains("passed")
        {
            read += 1;
            assert!(read < 1000, "the items do not go away");
            self.cmd("tag @e[type=minecraft:item,limit=1] add read");
            let out = self.cmd(&format!("data get entity {READ} Pos"));
            let pos: Vec<f64> = out
                .split(['[', ',', ']'])
                .filter_map(|part| part.trim().strip_suffix('d')?.parse().ok())
                .collect();
            assert_eq!(pos.len(), 3, "a position: {out}");
            let stack = self.stack();
            let slot = (0..cells).find(|i| {
                let (x, z) = cell(*i);
                (pos[0] - f64::from(x) - 0.5).abs() < 2.0
                    && (pos[2] - f64::from(z) - 0.5).abs() < 2.0
            });
            match slot {
                Some(i) => found[i].push(stack),
                None => strays.push(stack),
            }
            self.cmd("kill @e[type=minecraft:item,tag=read]");
        }
        // A killed creature (the silverfish of an infested block) never finishes dying while
        // the game is frozen and still blocks a placement: move it off the grid first.
        self.cmd("tp @e[type=!minecraft:player] -12 -50 -12");
        self.cmd("kill @e[type=!minecraft:player]");
        for items in &mut found {
            items.sort();
        }
        (found, strays)
    }

    /// The `mineable` tool type of the block in the cell.
    fn mineable(&mut self, x: i32, z: i32, block: &str) -> Option<&'static str> {
        match block {
            "cobweb" => return Some("sword"),
            // Any such tool breaks a pot into its sherds.
            "decorated_pot" => return Some("pickaxe"),
            _ => {}
        }
        ["pickaxe", "axe", "shovel", "hoe"]
            .into_iter()
            .find(|tool| {
                self.cmd(&format!(
                    "execute if block {x} {Y} {z} #minecraft:mineable/{tool}"
                ))
                .contains("passed")
            })
    }

    /// Builds `batch` (indices into `cases`), digs it holding `tool` and records the rows.
    async fn round(&mut self, label: &str, cases: &[Case], batch: &[usize], tool: &str) {
        let first = label == "hand";
        let chosen: Vec<&Case> = batch.iter().map(|i| &cases[*i]).collect();
        let how = self.build(&chosen).await;
        let mut about = Vec::new();
        if first {
            for (i, (&index, case)) in batch.iter().zip(&chosen).enumerate() {
                let (x, z) = cell(i);
                let tool = self.mineable(x, z, &case.block);
                self.tools[index] = tool;
                let data = self.block_data(x, z);
                about.push(format!("tool {tool:?}, data {data}"));
            }
        }
        // No item may lie there before the dig: one would count as a drop of its cell.
        self.pump(150).await;
        let (before, strays) = self.harvest(batch.len());
        for (i, case) in chosen.iter().enumerate() {
            if !before[i].is_empty() {
                self.rows.push((
                    format!("{label} items before digging {}", case.name),
                    before[i].join(" + "),
                ));
            }
        }
        if !strays.is_empty() {
            self.rows.push((
                format!("{label} strays before digging {}", chosen[0].name),
                format!("{strays:?}"),
            ));
        }
        self.hold(tool);
        let from = self.alpha.mark();
        let mut last = 0;
        for i in 0..batch.len() {
            let (x, z) = cell(i);
            last = self
                .alpha
                .start_dig(BlockPos::new(x, Y, z), FACE_UP)
                .await
                .unwrap();
            // Paper kicks above 500 packets in 7 s.
            self.pump(20).await;
        }
        self.acked(from, last).await;
        let gone: Vec<bool> = chosen
            .iter()
            .enumerate()
            .map(|(i, case)| {
                let (x, z) = cell(i);
                !self.holds(x, z, &case.block)
            })
            .collect();
        let (items, strays) = self.harvest(batch.len());
        for (i, case) in chosen.iter().enumerate() {
            let state = if gone[i] { "gone" } else { "stays" };
            let drops = if items[i].is_empty() {
                "nothing".to_owned()
            } else {
                items[i].join(" + ")
            };
            let mut value = format!("{} {state} | {drops}", how[i]);
            if let Some(about) = about.get(i) {
                value = format!("{value} | {about}");
            }
            self.rows.push((format!("{label} {}", case.name), value));
        }
        if !strays.is_empty() {
            self.rows.push((
                format!("{label} strays of {}", chosen[0].name),
                format!("{strays:?}"),
            ));
        }
    }

    /// Every case, `tool_of` giving what to hold, or `None` to leave a case out.
    async fn rounds(
        &mut self,
        label: &str,
        cases: &[Case],
        tool_of: impl Fn(&Case, Option<&'static str>) -> Option<String>,
    ) {
        let mut by_tool: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, case) in cases.iter().enumerate() {
            if let Some(tool) = tool_of(case, self.tools[i]) {
                by_tool.entry(tool).or_default().push(i);
            }
        }
        let started = Instant::now();
        for (tool, all) in by_tool {
            for batch in all.chunks(batch_size()) {
                self.round(label, cases, batch, &tool).await;
            }
        }
        println!("round {label}: {:.0} s", started.elapsed().as_secs_f64());
    }
}

/// Runs the whole script on one server.
async fn script(
    mut rcon: Rcon,
    addr: SocketAddr,
    version: GameVersion,
    cases: &[Case],
) -> Vec<(String, String)> {
    let mut alpha = Session::join_login(addr, "Alpha", &LoginOptions::for_version(addr, version))
        .await
        .unwrap();
    alpha.wait_ready().await.unwrap();
    for command in [
        "gamerule spawn_mobs false".to_owned(),
        "gamerule random_tick_speed 0".to_owned(),
        "forceload add -16 -16 47 47".to_owned(),
        format!("fill -1 {} -1 35 {} 35 minecraft:stone", Y - 2, Y - 1),
        format!("tp Alpha {MIDDLE}.5 {Y} {MIDDLE}.5"),
        "effect give Alpha minecraft:haste infinite 255".to_owned(),
        "attribute Alpha minecraft:block_break_speed base set 1024".to_owned(),
        "attribute Alpha minecraft:block_interaction_range base set 64".to_owned(),
    ] {
        let answer = rcon.command(&command).unwrap();
        println!("{version:?} `{command}`: {answer}");
    }
    alpha.pump_for(Duration::from_secs(2)).await.unwrap();
    alpha.look(180.0, 0.0).await.unwrap();
    alpha.pump_for(Duration::from_millis(500)).await.unwrap();
    rcon.command("tick freeze").unwrap();
    rcon.command("kill @e[type=!minecraft:player]").unwrap();
    let mut rig = Rig {
        rcon,
        alpha,
        rows: Vec::new(),
        tools: vec![None; cases.len()],
    };
    rig.rounds("hand", cases, |_, _| Some("minecraft:air".to_owned()))
        .await;
    rig.rounds("tool", cases, |_, tool| {
        tool.map(|tool| format!("minecraft:diamond_{tool}"))
    })
    .await;
    rig.rounds("silk", cases, |_, tool| {
        let tool = tool.unwrap_or("pickaxe");
        Some(format!(
            "minecraft:diamond_{tool}[minecraft:enchantments={{\"minecraft:silk_touch\":1}}]"
        ))
    })
    .await;
    rig.rounds("shears", cases, |_, _| Some("minecraft:shears".to_owned()))
        .await;
    for n in 1..=REPEATS {
        rig.rounds(&format!("hand #{n}"), cases, |case, _| {
            drawn(case).then(|| "minecraft:air".to_owned())
        })
        .await;
    }
    rig.rows
}

fn registry(version: GameVersion, name: &str) -> Vec<String> {
    let registry = plank_data::registry::static_registry_for(version, name).unwrap();
    (0..registry.len())
        .map(|id| {
            let entry = registry.entry(u32::try_from(id).unwrap()).unwrap();
            entry.strip_prefix("minecraft:").unwrap_or(entry).to_owned()
        })
        .collect()
}

/// Prints, per round, the blocks with an item that Paper's player did not place, and every
/// row of the decorated pot.
fn report_placement(mode: &str, cases: &[Case], paper: &[(String, String)]) {
    let rows: BTreeMap<&str, &str> = paper
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    for round in ["hand ", "tool ", "silk ", "shears "] {
        let unplaced: Vec<&str> = cases
            .iter()
            .filter(|case| case.item.is_some())
            .filter(|case| {
                rows.get(format!("{round}{}", case.name).as_str())
                    .is_some_and(|v| !v.starts_with("player "))
            })
            .map(|case| case.name.as_str())
            .collect();
        println!(
            "{mode} {round}: Paper's player did not place {}: {unplaced:?}",
            unplaced.len()
        );
    }
    let unbuilt: Vec<&str> = cases
        .iter()
        .filter(|case| {
            rows.get(format!("hand {}", case.name).as_str())
                .is_some_and(|v| v.starts_with("not placed"))
        })
        .map(|case| case.name.as_str())
        .collect();
    println!("{mode}: Paper's cell stayed empty for {unbuilt:?}");
    for (label, value) in paper.iter().filter(|(l, _)| l.contains("decorated_pot")) {
        println!("{mode} Paper {label}: {value}");
    }
}

/// Runs the script on both servers at once and fails once, naming every row that differs.
fn every_block(
    mode: &str,
    version: GameVersion,
    paper: (Rcon, SocketAddr),
    plank: (Rcon, SocketAddr),
) {
    let blocks = registry(version, "minecraft:block");
    let items: BTreeSet<String> = registry(version, "minecraft:item").into_iter().collect();
    let cases = cases(&blocks, &items);
    let run = |(rcon, addr): (Rcon, SocketAddr)| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(script(rcon, addr, version, &cases))
    };
    let (paper, plank) = std::thread::scope(|scope| {
        let paper = scope.spawn(|| run(paper));
        let plank = run(plank);
        (paper.join().expect("the Paper script"), plank)
    });

    // Every block of the registry is compared or named.
    let compared: BTreeSet<&str> = cases.iter().map(|case| case.block.as_str()).collect();
    for block in &blocks {
        assert!(
            compared.contains(block.as_str()) || SKIPPED.iter().any(|(s, _)| s == block),
            "{mode}: {block} is neither compared nor named"
        );
    }
    for (block, why) in SKIPPED {
        println!("{mode} skipped {block}: {why}");
    }
    let plank: BTreeMap<&str, &str> = plank
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let mut failures = Vec::new();
    // Controls: a rig that breaks or reads nothing is equal on both sides.
    for (label, needed) in [
        (
            "hand oak_planks",
            "player gone | {count:1,id:\"minecraft:oak_planks\"}",
        ),
        (
            "tool stone",
            "player gone | {count:1,id:\"minecraft:cobblestone\"}",
        ),
        (
            "silk stone",
            "player gone | {count:1,id:\"minecraft:stone\"}",
        ),
    ] {
        let found = paper.iter().find(|(l, _)| l == label).map(|(_, v)| v);
        if !found.is_some_and(|v| v.starts_with(needed)) {
            failures.push(format!("CONTROL {label}: {found:?}"));
        }
    }
    let count = |how: &str| {
        paper
            .iter()
            .filter(|(l, v)| {
                l.starts_with("hand ") && !l.starts_with("hand #") && v.starts_with(how)
            })
            .count()
    };
    println!(
        "{mode}: {} blocks, {} cases, {} rows; Paper placed {} by player, {} by command, {} not",
        blocks.len(),
        cases.len(),
        paper.len(),
        count("player"),
        count("command"),
        count("not placed"),
    );
    report_placement(mode, &cases, &paper);
    // A cell that stayed empty compares nothing: the case must be named or built.
    for (label, value) in &paper {
        if value.starts_with("not placed") {
            failures.push(format!("NOT BUILT {label}: {value}"));
        }
    }
    failures.extend(compare_rows(&paper, &plank));
    let paper_labels: BTreeSet<&str> = paper.iter().map(|(l, _)| l.as_str()).collect();
    for (label, value) in &plank {
        if !paper_labels.contains(label) {
            failures.push(format!("ONLY PLANK {label}: {value}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{mode}: {} problems in {} rows\n\n{}",
        failures.len(),
        paper.len(),
        failures.join("\n")
    );
}

#[test]
#[ignore = "Docker: throwaway Paper 26.3 beside an in-process Plank"]
fn every_block_broken_26_3() {
    ensure_paper().expect("the Paper reference container (runtime source)");
    let world = TempWorld::empty().unwrap();
    let props = PaperProps::flat(4)
        .with("spawn-protection", "0")
        .with("generate-structures", "false");
    let paper = ThrowawayPaper::start(world.path(), &props).expect("start a throwaway Paper 26.3");
    let rcon = paper
        .rcon_target()
        .wait_ready(Duration::from_secs(60))
        .expect("Paper RCON");
    let (plank, plank_rcon) = start_plank_26_3();
    every_block(
        "26.3",
        GameVersion::V26_3,
        (rcon, paper.addr()),
        (plank_rcon, plank.local_addr()),
    );
}

#[test]
#[ignore = "Docker: throwaway Paper and Plank 26.4 servers"]
fn every_block_broken_26_4() {
    let (paper, rcon) = start_paper_26_4(4);
    let (plank, plank_rcon) = start_plank_26_4(4);
    every_block(
        "26.4",
        GameVersion::V26_4,
        (rcon, paper.addr()),
        (plank_rcon, plank.local_addr()),
    );
}
