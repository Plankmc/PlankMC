//! Exploration maps against a throwaway Paper 26.3 on a normal world (v1.0 gap: the
//! `exploration_map` seam of trades and chest loot).
//!
//! A normal Paper world is generated once (seed 1234567890, structures on), with a lit stone
//! room at the spawn point the tick lab sets (`0 -60 0`), so the flat-world conventions of
//! [`crate::differential_mobs`] work in it. Every scenario then runs on two copies of that
//! world: one Paper, one in-process Plank, each producing the same kind of text (offers and
//! other packets, normalised) and saving its world. The texts and the saved map documents and
//! item decorations must agree.
//!
//! * [`cartographer_mansion_map`]: a level-5 cartographer's guaranteed mansion map offer,
//!   bought; the offer (map id masked), the saved map document (centre, scale, dimension,
//!   tracking, locked) and the item's target decoration are compared.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_exploration_maps::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use plank_anvil::nbt_file::read_gzip_nbt;
use plank_nbt::{Compound, Tag};
use plank_protocol::Decode;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::inventory::ClickType;
use plank_protocol::packets::play::{MerchantOffer, MerchantOffers as OffersPacket, SelectTrade};
use plank_protocol::types::{EncodedItemCost, EncodedStack, VarInt};
use plank_testkit::fixtures::copy_tree;
use plank_testkit::harness::TempWorld;
use plank_testkit::inventory_cases::blind;
use plank_testkit::paper::{PaperProps, ThrowawayPaper};
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};
use plank_types::{BlockPos, offline_uuid};

use crate::differential_mobs::{ALPHA, Body, Lab, Style, diff, runtime};
use crate::differential_villages::push;

// =============================================================================================
// The world the lab runs in
// =============================================================================================

/// The normal world both servers start from: Paper's normal generation at the lab's fixed seed
/// (1234567890, the reference seed), structures on, with a lit stone room at the spawn point the
/// tick lab sets (`0 -60 0`): in a normal world that point is underground, and the lab's flat
/// world puts a player's feet at `y = -60` on solid ground.
fn normal_world() -> TempWorld {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path().join("world");
    let paper = ThrowawayPaper::start(&dir, &PaperProps::normal(6)).unwrap();
    // The room is in chunk (0, 0), which a fresh world does not keep loaded.
    paper.rcon("forceload add 0 0").unwrap();
    paper.rcon("fill 0 -61 0 8 -61 8 minecraft:stone").unwrap();
    paper.rcon("fill 0 -60 0 8 -58 8 minecraft:air").unwrap();
    paper.rcon("setblock 4 -58 4 minecraft:glowstone").unwrap();
    paper.rcon("forceload remove all").unwrap();
    let out = TempWorld::empty().unwrap();
    std::fs::remove_dir(out.path()).unwrap();
    paper.stop_and_copy_world(out.path()).unwrap();
    out
}

/// A private copy of `world`.
fn copy_of(world: &Path) -> TempWorld {
    let copy = TempWorld::empty().unwrap();
    std::fs::remove_dir(copy.path()).unwrap();
    copy_tree(world, copy.path()).unwrap();
    copy
}

/// Runs `body` on a `kind` server started from `setup`'s world, stops it and returns the
/// scenario's lines with the saved world.
fn run_keeping_world(setup: &TickSetup, kind: Kind, body: Body) -> (Vec<String>, TempWorld) {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    let result = runtime().block_on(async {
        let script = TickScript::start(&server, &[ALPHA]).await?;
        let mut lab = Lab::new(script);
        let result = body(&mut lab).await;
        let Lab { s, out } = lab;
        let _ = s.finish().await;
        result.map(|()| out)
    });
    let world = server
        .stop()
        .unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}"));
    let out = result.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    (out, world)
}

// =============================================================================================
// Packet rendering
// =============================================================================================

/// An item id and count (`minecraft:` dropped).
fn item_and_count(id: i32, count: i32) -> String {
    let name = u32::try_from(id)
        .ok()
        .and_then(|id| plank_items::registry::entry_of("minecraft:item", id))
        .map_or_else(
            || format!("#{id}"),
            |n| n.trim_start_matches("minecraft:").to_owned(),
        );
    format!("{name} x{count}")
}

/// A cost (`ItemCost` wire).
fn cost(cost: &EncodedItemCost) -> String {
    cost.item_and_count()
        .map_or_else(|| "empty".to_owned(), |(i, c)| item_and_count(i, c))
}

/// `line` with the map id component's value masked (`map_id=Int(0)` → `map_id=Int(?)`).
fn mask_map_id(line: &str) -> String {
    const KEY: &str = "map_id=Int(";
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(i) = rest.find(KEY) {
        let start = i + KEY.len();
        out.push_str(&rest[..start]);
        out.push('?');
        let after = &rest[start..];
        let end = after.find(')').unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// A stack with its components (`plank_testkit::inventory_cases::stack_text`), the map id
/// masked.
fn stack_with_components(stack: &EncodedStack) -> String {
    match plank_testkit::stacks::decode_stack(stack) {
        Ok(s) => mask_map_id(&plank_testkit::inventory_cases::stack_text(&s)),
        Err(e) => format!("<{e}>"),
    }
}

/// The map id of a stack (`minecraft:map_id`), `None` when it holds no map.
fn stack_map_id(stack: &EncodedStack) -> Option<i32> {
    let stack = plank_testkit::stacks::decode_stack(stack).ok()?;
    match stack.get(plank_items::ComponentType::MAP_ID) {
        Some(plank_items::ComponentValue::Int(id)) => Some(*id),
        _ => None,
    }
}

/// One offer as a line (the map id masked inside the sold stack).
fn offer_line(offer: &MerchantOffer) -> String {
    let buy_b = offer.buy_b.as_ref().map_or_else(|| "-".to_owned(), cost);
    format!(
        "offer {} + {buy_b} -> {} stock={} uses={} max={} xp={} special={} mult={} demand={}",
        cost(&offer.buy_a),
        stack_with_components(&offer.sell),
        offer.out_of_stock,
        offer.uses,
        offer.max_uses,
        offer.xp,
        offer.special_price_diff,
        offer.price_multiplier,
        offer.demand
    )
}

/// Every packet of `id` Alpha received in record `index`, decoded.
fn record_packets<T: Decode>(lab: &mut Lab<'_>, index: usize, id: i32) -> Vec<T> {
    let range = {
        let record = &lab.s.records()[index];
        record
            .players
            .iter()
            .find(|p| p.name == ALPHA)
            .map(|step| (step.start, step.end))
    };
    let Some((start, end)) = range else {
        return Vec::new();
    };
    let Ok(session) = lab.s.session(ALPHA) else {
        return Vec::new();
    };
    session
        .trace()
        .packets
        .get(start..end)
        .unwrap_or_default()
        .iter()
        .filter(|packet| packet.id == id)
        .filter_map(|packet| plank_protocol::decode_exact::<T>(packet.body.as_slice()).ok())
        .collect()
}

/// The offers packets of records `from..`.
fn offers_since(lab: &mut Lab<'_>, from: usize) -> Vec<OffersPacket> {
    let end = lab.s.records().len();
    (from..end)
        .flat_map(|index| record_packets::<OffersPacket>(lab, index, cb::MERCHANT_OFFERS))
        .collect()
}

/// The last container id of the open screens in records `from..`.
fn last_open_id(lab: &mut Lab<'_>, from: usize) -> Option<i32> {
    let end = lab.s.records().len();
    let mut last = None;
    for index in from..end {
        for open in
            record_packets::<plank_protocol::packets::play::OpenScreen>(lab, index, cb::OPEN_SCREEN)
        {
            last = Some(open.container_id.0);
        }
    }
    last
}

/// Steps until a merchant offers packet arrived in records `from..`, and returns its offers.
/// The cartographer's first menu builds its trades (the structure search) before answering,
/// which can take longer than one settle's quiet window.
async fn wait_for_offers(lab: &mut Lab<'_>, from: usize) -> Result<OffersPacket> {
    for _ in 0..600 {
        if let Some(offers) = offers_since(lab, from).pop() {
            return Ok(offers);
        }
        lab.steps("wait for the merchant screen", 1).await?;
    }
    let end = lab.s.records().len();
    let lines: Vec<String> = (from.max(end.saturating_sub(3))..end)
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .collect();
    bail!("no merchant offers packet arrived; the last records: {lines:#?}");
}

// =============================================================================================
// Saved data
// =============================================================================================

/// A map document read from a world copy: where it was, and its compared fields.
struct SavedMap {
    /// The path relative to the world, for the log.
    path: PathBuf,
    /// The `data` compound.
    data: Compound,
}

/// Every `maps/<id>.dat` document (not the id counter) under `world`, at the root data folder
/// (Paper) or the overworld's (Plank), by map id.
fn saved_maps(world: &Path) -> BTreeMap<i32, SavedMap> {
    let mut out = BTreeMap::new();
    let dirs = [
        world.join("data/minecraft/maps"),
        world.join("dimensions/minecraft/overworld/data/minecraft/maps"),
    ];
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("dat") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<i32>().ok())
            else {
                continue;
            };
            let tag = read_gzip_nbt(&path)
                .unwrap()
                .unwrap_or_else(|| panic!("{} vanished", path.display()));
            let data = tag
                .compound("data")
                .unwrap_or_else(|| panic!("{} has no data compound", path.display()))
                .clone();
            let relative = path.strip_prefix(world).unwrap_or(&path).to_path_buf();
            let previous = out.insert(
                id,
                SavedMap {
                    path: relative,
                    data,
                },
            );
            assert!(previous.is_none(), "map {id} is stored twice");
        }
    }
    out
}

/// One saved map document as the compared line: every stored field of the map except the
/// colours, which [`compare_colours`] compares pixel by pixel (the markers are lists).
fn saved_map_line(map: &SavedMap) -> String {
    let data = &map.data;
    let flag = |key: &str| data.byte(key).map(|b| b != 0);
    format!(
        "map dimension={:?} center=({:?},{:?}) scale={:?} tracking={:?} unlimited={:?} locked={:?} banners={:?} frames={:?}",
        data.string("dimension"),
        data.int("xCenter"),
        data.int("zCenter"),
        data.byte("scale"),
        flag("trackingPosition"),
        flag("unlimitedTracking"),
        flag("locked"),
        data.list("banners"),
        data.list("frames"),
    )
}

/// The saved colour bytes of both maps, pixel by pixel: the count of differing pixels and the
/// first ones are in the failure text. Paper's map must not be blank (an all-transparent map
/// would make two empty previews equal), and the size is the full 128 x 128.
fn compare_colours(what: &str, paper: &SavedMap, plank: &SavedMap) {
    let colours = |map: &SavedMap, server: &str| -> Vec<i8> {
        map.data
            .byte_array("colors")
            .unwrap_or_else(|| panic!("{what}: {server}'s map has no colors array"))
            .to_vec()
    };
    let paper_colours = colours(paper, "Paper");
    let plank_colours = colours(plank, "Plank");
    assert_eq!(
        paper_colours.len(),
        128 * 128,
        "{what}: Paper's colour size"
    );
    assert_eq!(
        plank_colours.len(),
        128 * 128,
        "{what}: Plank's colour size"
    );
    let painted = paper_colours.iter().filter(|&&c| c != 0).count();
    println!("{what}: Paper's map paints {painted} of 16384 pixels");
    assert!(painted > 0, "{what}: Paper's map is blank");
    let differing: Vec<usize> = (0..paper_colours.len())
        .filter(|&i| paper_colours[i] != plank_colours[i])
        .collect();
    let first: Vec<String> = differing
        .iter()
        .take(10)
        .map(|&i| {
            format!(
                "pixel ({}, {}): Paper {} Plank {}",
                i % 128,
                i / 128,
                paper_colours[i].cast_unsigned(),
                plank_colours[i].cast_unsigned()
            )
        })
        .collect();
    println!("{what}: {} differing pixels", differing.len());
    assert!(
        differing.is_empty(),
        "{what}: {} of 16384 map pixels differ, first:\n{}",
        differing.len(),
        first.join("\n")
    );
}

/// The map items of the saved player: map id and decoration lines
/// (`key type x z rotation`).
fn player_maps(world: &Path) -> Vec<(i32, Vec<String>)> {
    let path = world
        .join("players/data")
        .join(format!("{}.dat", offline_uuid(ALPHA)));
    let tag = read_gzip_nbt(&path)
        .unwrap()
        .unwrap_or_else(|| panic!("no saved player at {}", path.display()));
    let mut out = Vec::new();
    for entry in tag.list("Inventory").unwrap_or_default() {
        let Tag::Compound(entry) = entry else {
            continue;
        };
        let Some(components) = entry.compound("components") else {
            continue;
        };
        let Some(id) = components.int("minecraft:map_id") else {
            continue;
        };
        let mut decorations = Vec::new();
        if let Some(decorations_tag) = components.compound("minecraft:map_decorations") {
            for (key, value) in decorations_tag.iter() {
                let Tag::Compound(decoration) = value else {
                    continue;
                };
                decorations.push(format!(
                    "{key} type={} x={} z={} rotation={}",
                    decoration.string("type").unwrap_or("?"),
                    decoration
                        .get("x")
                        .map_or_default(plank_testkit::blocks_cases::canon),
                    decoration
                        .get("z")
                        .map_or_default(plank_testkit::blocks_cases::canon),
                    decoration
                        .get("rotation")
                        .map_or_default(plank_testkit::blocks_cases::canon),
                ));
            }
        }
        decorations.sort();
        out.push((id, decorations));
    }
    out
}

/// The one map the player took, with its target decoration of `expected` type checked.
fn one_map(world: &Path, side: &str, expected: &str) -> (i32, Vec<String>) {
    let maps = player_maps(world);
    assert_eq!(
        maps.len(),
        1,
        "{side}: expected one taken map in the player's inventory, got {maps:?}"
    );
    let (id, decorations) = maps.into_iter().next().unwrap();
    let wanted = format!("type=minecraft:{expected}");
    assert!(
        decorations.iter().any(|d| d.contains(&wanted)),
        "{side}: the taken map has no {expected} target decoration: {decorations:?}"
    );
    (id, decorations)
}

// =============================================================================================
// The cartographer's mansion map
// =============================================================================================

/// A level-5 cartographer with no offers yet: its first menu generates them, running the
/// mansion map's exploration function.
const CARTOGRAPHER: &str = "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,\
    VillagerData:{type:\"minecraft:plains\",profession:\"minecraft:cartographer\",level:5},\
    VillagerDataFinalized:1b,Xp:0}";

async fn cartographer_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 6000",
        "difficulty peaceful",
        "gamerule spawn_mobs false",
        "gamerule advance_time false",
    ])
    .await?;
    // The map trade wants emeralds and a compass.
    lab.cmd("give Alpha minecraft:emerald 14").await?;
    lab.cmd("give Alpha minecraft:compass 1").await?;
    // Diagnostics only: where the ring search puts the nearest mansion (not compared: the
    // command's text is the command's, the map checks the search's result).
    let located = lab.cmd("locate structure minecraft:mansion").await?;
    println!("located mansion: {}", located.trim());
    let villager = lab
        .summon("cartographer", "villager", [2.5, -60.0, 0.5], CARTOGRAPHER)
        .await?;
    // Diagnostics only: both servers must hold the player and the villager in the room.
    for query in [
        "data get entity Alpha Pos",
        "data get entity @e[tag=m,limit=1] Pos",
    ] {
        let answer = lab.cmd(query).await?;
        println!("{query}: {}", answer.trim());
    }
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    lab.interact("open", &villager).await?;
    let offers = wait_for_offers(lab, from).await?;
    let mut lines: Vec<String> = offers.offers.iter().map(offer_line).collect();
    lines.sort();
    push(lab, "offers", lines.clone());
    let map_index = offers
        .offers
        .iter()
        .position(|offer| stack_map_id(&offer.sell).is_some())
        .with_context(|| format!("the cartographer has no map offer: {lines:#?}"))?;
    let window = last_open_id(lab, from).context("no merchant screen opened")?;
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&SelectTrade {
            item: VarInt(i32::try_from(map_index).unwrap()),
        })
        .await?;
    lab.s.end("select the map", &marks).await?;
    lab.steps("selected", 2).await?;
    lab.s
        .click_step_handled("take", ALPHA, &blind(window, 2, 0, ClickType::QuickMove))
        .await?;
    lab.steps("taken", 3).await?;
    lab.s.close_menu("close", ALPHA, window).await?;
    lab.steps("closed", 2).await?;
    Ok(())
}

/// Runs `body` on Paper and Plank from copies of the normal `base` world, then compares the
/// scenario's lines and, after both saved, the one map with `expected` target decoration:
/// its saved document and the item's decorations.
fn differential_on_world(name: &str, base: &TempWorld, body: Body, expected: &str) {
    let setup = TickSetup::default();
    let paper_world = copy_of(base.path());
    let plank_world = copy_of(base.path());
    let (paper_lines, paper_saved) = run_keeping_world(
        &setup.clone().with_world(paper_world.path()),
        Kind::Paper,
        body,
    );
    let (plank_lines, plank_saved) =
        run_keeping_world(&setup.with_world(plank_world.path()), Kind::Plank, body);

    // Both servers made a map with the target decoration before anything is compared.
    let (paper_id, paper_decorations) = one_map(paper_saved.path(), "Paper", expected);
    let (plank_id, plank_decorations) = one_map(plank_saved.path(), "Plank", expected);

    let problems = diff(&paper_lines, &plank_lines);
    assert!(
        problems.is_empty(),
        "{name}: {} differences\n{}",
        problems.len(),
        problems.join("\n")
    );

    let paper_maps = saved_maps(paper_saved.path());
    let plank_maps = saved_maps(plank_saved.path());
    println!(
        "Paper map files: {:?}, Plank map files: {:?}",
        paper_maps.values().map(|m| &m.path).collect::<Vec<_>>(),
        plank_maps.values().map(|m| &m.path).collect::<Vec<_>>()
    );
    let paper_map = paper_maps.get(&paper_id).expect("Paper saved no map data");
    let plank_map = plank_maps.get(&plank_id).expect("Plank saved no map data");
    let fields = diff(&[saved_map_line(paper_map)], &[saved_map_line(plank_map)]);
    assert!(
        fields.is_empty(),
        "saved map data differs:\n{}",
        fields.join("\n")
    );
    compare_colours(name, paper_map, plank_map);
    assert_eq!(
        paper_decorations, plank_decorations,
        "the taken maps' decorations differ"
    );
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn cartographer_mansion_map() {
    let base = normal_world();
    differential_on_world(
        "cartographer_mansion_map",
        &base,
        |lab| Box::pin(cartographer_body(lab)),
        "mansion",
    );
}

// =============================================================================================
// A shipwreck map chest
// =============================================================================================

/// The last content of every slot of the open menu in records `from..`: the stack's map id
/// (when it holds a map) and its rendered stack.
fn menu_slots(lab: &mut Lab<'_>, from: usize) -> BTreeMap<usize, (Option<i32>, String)> {
    use plank_testkit::stacks::decode_container_set_content;

    let mut slots: BTreeMap<usize, (Option<i32>, String)> = BTreeMap::new();
    let end = lab.s.records().len();
    for index in from..end {
        let range = lab.s.records()[index]
            .players
            .iter()
            .find(|p| p.name == ALPHA)
            .map(|step| (step.start, step.end));
        let Some((start, end)) = range else {
            continue;
        };
        let Ok(session) = lab.s.session(ALPHA) else {
            continue;
        };
        for packet in session
            .trace()
            .packets
            .get(start..end)
            .unwrap_or_default()
            .iter()
            .filter(|packet| packet.id == cb::CONTAINER_SET_CONTENT)
        {
            let Ok(content) = decode_container_set_content(packet.body.as_slice()) else {
                continue;
            };
            for (slot, stack) in content.items.iter().enumerate() {
                if stack.is_empty() {
                    slots.remove(&slot);
                } else {
                    slots.insert(slot, (stack_map_id(stack), stack_with_components(stack)));
                }
            }
        }
    }
    slots
}

async fn chest_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 6000",
        "difficulty peaceful",
        "gamerule spawn_mobs false",
        "gamerule advance_time false",
        // The first pool of the shipwreck map table is the buried treasure map (discarded
        // when no treasure is found); the seed fixes the rest of the roll.
        "setblock 2 -60 2 minecraft:chest[facing=north]{LootTable:\"minecraft:chests/shipwreck_map\",LootTableSeed:42L}",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.s
        .use_on_step_handled("open", ALPHA, BlockPos::new(2, -60, 2), 1)
        .await?;
    lab.steps("menu", 2).await?;
    let window = last_open_id(lab, from).context("no chest screen opened")?;
    let slots = menu_slots(lab, from);
    let slot = slots
        .iter()
        .find(|(slot, (map, _))| **slot < 27 && map.is_some())
        .map(|(slot, _)| i16::try_from(*slot).unwrap())
        .context("the chest rolled no map")?;
    lab.s
        .click_step_handled("take", ALPHA, &blind(window, slot, 0, ClickType::QuickMove))
        .await?;
    lab.steps("taken", 2).await?;
    lab.s.close_menu("close", ALPHA, window).await?;
    lab.steps("closed", 2).await?;
    let contents: Vec<String> = slots
        .into_iter()
        .map(|(slot, (_, stack))| format!("slot {slot}: {stack}"))
        .collect();
    push(lab, "chest", contents);
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn shipwreck_map_chest() {
    let base = normal_world();
    differential_on_world(
        "shipwreck_map_chest",
        &base,
        |lab| Box::pin(chest_body(lab)),
        "red_x",
    );
}
