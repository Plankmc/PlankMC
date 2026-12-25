//! M11e SD: villager and trader commerce against a throwaway Paper 26.3.
//!
//! Shares the lab of [`crate::differential_mobs`] (see [`crate::differential_villages`]).
//!
//! * [`merchant_open`]: right-clicking a farmer and a wandering trader opens the merchant
//!   screen; the open screen (title, menu type) and the decoded offers packet are compared
//!   (costs, result, uses, level state, restock flags).
//! * [`trade_take`]: `select_trade` moves the payment out of the inventory, taking the result
//!   awards xp and counts the use; the packets, the saved villager (xp, offers) and the
//!   offers packets are compared. The random xp orb and the throttled yes/no sound are masked.
//! * [`trade_statistics`]: a left click, a number key and Ctrl+Q on the result: the payment
//!   left, the villager's uses, the thrown results and the `crafted` statistic.
//! * [`special_prices`]: gossip reputation and hero of the village discount the offers by
//!   the source's integer/float formula, compared in the offers packet.
//! * [`restock_demand_day`]: a brain villager trades out, restocks at its job site with
//!   the menu open (the restock reaches the client), then idles across a day and the
//!   catch-up drops the demand back.
//! * [`sleeping_trade`]: a sleeping villager opens nothing; after waking it trades.
//! * [`fresh_offers_26_4`]: fresh villagers (a level-4 farmer, a level-1 weaponsmith, a
//!   level-1 librarian and a wandering trader) generate their offers from the shipped trade
//!   data on open; the offers packets are compared. The farmer's cake cost, the
//!   weaponsmith's enchanted iron sword uses and the wandering trader's common pool differ
//!   between the releases, so a server serving the other release's trades disagrees.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_trades::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use anyhow::Result;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    ClickType, ContainerClick, MerchantOffers as OffersPacket, OpenScreen, SelectTrade,
    ServerboundContainerClose,
};
use plank_protocol::types::{HashedStack, VarInt};
use plank_protocol::{Decode, decode_exact};

use plank_nbt::Compound;

use crate::differential_mobs::{
    ALPHA, Lab, Style, differential, differential_with, preamble, setup,
};
use crate::differential_villages::{gossips_field, key_lines, push, saved_with_tag};

/// The first int array of a command answer (`pos: [I; x, y, z]`).
fn int_array(text: &str) -> Option<[i32; 3]> {
    let start = text.find("[I; ")?;
    let nums = &text[start + 4..];
    let end = nums.find(']')?;
    let parts: Vec<i32> = nums[..end]
        .split(',')
        .filter_map(|p| p.trim().parse().ok())
        .collect();
    (parts.len() == 3).then(|| [parts[0], parts[1], parts[2]])
}

/// A farmer with one fixed offer.
const FARMER: &str = "Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,\
    VillagerData:{type:\"minecraft:plains\",profession:\"minecraft:farmer\",level:1},\
    VillagerDataFinalized:1b,Xp:0,\
    Offers:{Recipes:[{buy:{id:\"minecraft:emerald\",count:2},sell:{id:\"minecraft:bread\",count:3},\
    maxUses:4,xp:2,priceMultiplier:0.05f}]}";

/// The farmer's NBT with `extra` appended, in braces.
fn farmer_nbt(extra: &str) -> String {
    format!("{{{FARMER}{extra}}}")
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

/// A cost (`ItemCost` wire: item, count, predicate).
fn cost(cost: &plank_protocol::types::EncodedItemCost) -> String {
    cost.item_and_count().map_or_else(
        || "empty".to_owned(),
        |(item, count)| item_and_count(item, count),
    )
}

/// A stack (`ItemStack` wire).
fn stack(stack: &plank_protocol::types::EncodedStack) -> String {
    stack.item_and_count().map_or_else(
        || "empty".to_owned(),
        |(item, count)| item_and_count(item, count),
    )
}

/// The offers packet as one line: the merchant state then one segment per offer.
fn offers_line(offers: &OffersPacket) -> String {
    use std::fmt::Write as _;

    let mut out = format!(
        "offers level={} xp={} progress={} restock={}",
        offers.villager_level.0, offers.villager_xp.0, offers.show_progress, offers.can_restock
    );
    for offer in &offers.offers {
        let buy_b = offer.buy_b.as_ref().map_or_else(|| "-".to_owned(), cost);
        let _ = write!(
            out,
            " | offer {} + {buy_b} -> {} stock={} uses={} max={} xp={} special={} mult={} demand={}",
            cost(&offer.buy_a),
            stack(&offer.sell),
            offer.out_of_stock,
            offer.uses,
            offer.max_uses,
            offer.xp,
            offer.special_price_diff,
            offer.price_multiplier,
            offer.demand
        );
    }
    out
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
        .filter_map(|packet| decode_exact::<T>(packet.body.as_slice()).ok())
        .collect()
}

/// The offers packets of records `from..`, as [`offers_line`]s.
fn offers_since(lab: &mut Lab<'_>, from: usize) -> Vec<String> {
    let end = lab.s.records().len();
    let mut out = Vec::new();
    for index in from..end {
        for offers in record_packets::<OffersPacket>(lab, index, cb::MERCHANT_OFFERS) {
            out.push(offers_line(&offers));
        }
    }
    out
}

/// The last container id of the open screens in records `from..`.
fn last_open_id(lab: &mut Lab<'_>, from: usize) -> Option<i32> {
    let end = lab.s.records().len();
    let mut last = None;
    for index in from..end {
        for open in record_packets::<OpenScreen>(lab, index, cb::OPEN_SCREEN) {
            last = Some(open.container_id.0);
        }
    }
    last
}

// =============================================================================================
// Open
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn merchant_open() {
    differential("trades_merchant_open", |lab| {
        Box::pin(merchant_open_body(lab))
    });
}

async fn merchant_open_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("time set 1000").await?;
    let farmer = lab
        .summon("farmer", "villager", [3.5, -60.0, 2.5], &farmer_nbt(""))
        .await?;
    let trader = lab
        .summon(
            "trader",
            "wandering_trader",
            [6.5, -60.0, 2.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,\
             Offers:{Recipes:[{buy:{id:\"minecraft:emerald\",count:1},\
             sell:{id:\"minecraft:oak_sapling\",count:2},maxUses:3,xp:1}]}}",
        )
        .await?;
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    lab.interact("open farmer", &farmer).await?;
    lab.steps("farmer menu", 2).await?;
    if let Some(id) = last_open_id(lab, from) {
        lab.s.close_menu("close farmer", ALPHA, id).await?;
    }
    let trader_from = lab.s.records().len();
    lab.interact("open trader", &trader).await?;
    lab.steps("trader menu", 2).await?;
    if let Some(id) = last_open_id(lab, trader_from) {
        lab.s.close_menu("close trader", ALPHA, id).await?;
    }
    let mut lines = offers_since(lab, from);
    lines.sort();
    push(lab, "offers", lines);
    lab.window("screens", from, Style::QUIET, &|l| {
        (l.starts_with("open w") || l.starts_with("other minecraft:merchant_offers"))
            .then(|| l.to_owned())
    });
    Ok(())
}

// =============================================================================================
// Taking a trade
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn trade_take() {
    differential("trades_take", |lab| Box::pin(trade_take_body(lab)));
}

async fn trade_take_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("time set 1000").await?;
    lab.cmd("gamemode survival Alpha").await?;
    let farmer = lab
        .summon("farmer", "villager", [3.5, -60.0, 2.5], &farmer_nbt(""))
        .await?;
    lab.cmd("give Alpha minecraft:emerald 5").await?;
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    lab.interact("open", &farmer).await?;
    lab.steps("menu", 2).await?;
    let window = last_open_id(lab, from).unwrap_or(1);
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&SelectTrade { item: VarInt(0) })
        .await?;
    lab.s.end("select", &marks).await?;
    lab.steps("selected", 2).await?;
    lab.s
        .click_step_handled(
            "take",
            ALPHA,
            &plank_testkit::inventory_cases::blind(
                window,
                2,
                0,
                plank_protocol::packets::play::inventory::ClickType::QuickMove,
            ),
        )
        .await?;
    lab.steps("taken", 3).await?;
    lab.s.close_menu("close", ALPHA, window).await?;
    lab.steps("closed", 2).await?;

    // The saved villager: xp and the offer's uses.
    let saved = saved_with_tag(lab, "m").await?;
    // Two equal empty rows would prove nothing.
    anyhow::ensure!(
        saved
            .iter()
            .any(|entity| offer_int(entity, "uses").unwrap_or(0) > 0),
        "nothing was traded"
    );
    let mut lines = Vec::new();
    for entity in &saved {
        lines.extend(key_lines(entity, &["VillagerData", "Xp", "Offers"]));
    }
    lines.sort();
    push(lab, "saved farmer", lines);

    // What the client saw: the offers packets and the menu slots.
    let mut offers = offers_since(lab, from);
    offers.sort();
    push(lab, "offers", offers);
    lab.window("trade packets", from, Style::QUIET, &|l| {
        if l.starts_with("add_entity") && l.contains("experience_orb") {
            return None;
        }
        if l.starts_with("take") || l.starts_with("set_experience") {
            return None;
        }
        if l.starts_with("entity_data") && l.contains("[8=") {
            // An orb's experience value.
            return None;
        }
        if l.contains("entity.villager.yes") || l.contains("entity.villager.no") {
            // Both servers throttle the trade-updated yes/no by the merchant's ambient
            // timer, whose phase follows each server's own ambient rolls (and the sound's
            // pitch is drawn per server): presence and pitch are not comparable here.
            return None;
        }
        (l.starts_with("slot w")
            || l.starts_with("content w")
            || l.starts_with("set_cursor_item")
            || l.starts_with("open w")
            || l.starts_with("other minecraft:merchant_offers")
            || l.starts_with("sound"))
        .then(|| l.to_owned())
    });
    Ok(())
}

// =============================================================================================
// Restock, demand and the idle day (brain villager at its job site)
// =============================================================================================

/// A brain-active farmer with one fixed offer: emerald x2 to bread x3, `priceMultiplier`
/// 0.25 so a demand of 4 raises the cost from 2 to 4.
/// With no trade experience and no job site yet, the brain would take the profession and
/// its offers away on its first tick: a villager that must keep an offer has Xp:1.
const FARMER_BRAIN: &str = "Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,\
    VillagerData:{type:\"minecraft:plains\",profession:\"minecraft:farmer\",level:1},\
    VillagerDataFinalized:1b,Xp:1,RestocksToday:0,\
    Offers:{Recipes:[{buy:{id:\"minecraft:emerald\",count:2},sell:{id:\"minecraft:bread\",count:3},\
    maxUses:4,xp:2,priceMultiplier:0.25f}]}";

/// Whether the saved villager still holds the fixed bread offer it was summoned with.
fn keeps_bread_offer(entity: &Compound) -> bool {
    entity
        .compound("Offers")
        .and_then(|offers| offers.list("Recipes")?.first()?.as_compound())
        .and_then(|offer| offer.compound("sell")?.string("id"))
        == Some("minecraft:bread")
}

/// One offer field of the saved farmer (`uses`, `demand`, ...), canonicalized as decimal.
fn offer_int(entity: &Compound, key: &str) -> Option<i32> {
    entity
        .compound("Offers")?
        .list("Recipes")?
        .first()?
        .as_compound()?
        .int(key)
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn trade_statistics() {
    differential("trades_statistics", |lab| {
        Box::pin(trade_statistics_body(lab))
    });
}

/// One click of Alpha on slot `slot` of the open merchant screen.
async fn click_trade_slot(
    lab: &mut Lab<'_>,
    label: &str,
    slot: i16,
    button: i8,
    input: ClickType,
) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&ContainerClick {
            container_id: VarInt(1),
            state_id: VarInt(0),
            slot,
            button,
            input,
            changed_slots: Vec::new(),
            carried: HashedStack::EMPTY,
        })
        .await?;
    lab.s.end(label, &marks).await?;
    lab.steps("after the click", 3).await?;
    Ok(())
}

async fn trade_statistics_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode survival Alpha",
        "clear Alpha",
        "scoreboard objectives add bread minecraft.crafted:minecraft.bread",
    ])
    .await?;
    let farmer = lab
        .summon("farmer", "villager", [2.5, -60.0, 0.5], &farmer_nbt(""))
        .await?;
    lab.cmd("give Alpha minecraft:emerald 8").await?;
    lab.steps("settle", 3).await?;
    lab.interact("open", &farmer).await?;
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&SelectTrade { item: VarInt(0) })
        .await?;
    lab.s.end("select", &marks).await?;
    for (label, button, input) in [
        ("left click", 0, ClickType::Pickup),
        ("number key", 8, ClickType::Swap),
        ("ctrl q", 1, ClickType::Throw),
    ] {
        click_trade_slot(lab, label, 2, button, input).await?;
        // What the left click left on the cursor goes into the inventory (menu slot 10).
        if input == ClickType::Pickup {
            click_trade_slot(lab, "put down", 10, 0, ClickType::Pickup).await?;
        }
        let answer = lab.cmd("scoreboard players get Alpha bread").await?;
        lab.out.push(format!("{label}: {answer}"));
    }
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&ServerboundContainerClose {
            container_id: VarInt(1),
        })
        .await?;
    lab.s.end("close", &marks).await?;
    anyhow::ensure!(
        offer_int(&saved_farmer(lab).await?, "uses").unwrap_or(0) > 0,
        "nothing was traded"
    );
    for command in [
        "data get entity @e[tag=m,limit=1] Offers.Recipes[0].uses",
        "clear Alpha minecraft:emerald 0",
        "clear Alpha minecraft:bread 0",
        "execute if entity @e[type=item]",
    ] {
        let answer = lab.cmd(command).await?;
        lab.out.push(format!("{command} -> {answer}"));
    }
    Ok(())
}

/// The saved tagged villager, failing the script when there is none.
async fn saved_farmer(lab: &mut Lab<'_>) -> Result<Compound> {
    let saved = saved_with_tag(lab, "m").await?;
    saved
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no tagged villager in the saved entities"))
}

/// Stands the tagged villager beside its composter at (2, -60, 2), within work reach.
async fn stand_at_site(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmd("tp @e[tag=m,limit=1] 2.5 -60 3.5").await?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn restock_demand_day() {
    differential("trades_restock_demand_day", |lab| {
        Box::pin(restock_demand_day_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn restock_demand_day_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "trades_restock_demand_day_26_4", |lab| {
        Box::pin(restock_demand_day_body(lab))
    });
}

async fn restock_demand_day_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // Day 4 noon-ish (100000 = 4 days + 4000): work hours, and a last-restock-check day
    // above zero so the next day's timeline period counts.
    lab.cmds(&[
        "time set 100000",
        "gamemode survival Alpha",
        "setblock 2 -60 2 minecraft:composter",
        "give Alpha minecraft:emerald 8",
    ])
    .await?;
    let from_summon = lab.s.records().len();
    // Not silent: the sound of its work is what shows that it has worked.
    let farmer = lab
        .summon(
            "farmer",
            "villager",
            [3.5, -60.0, 3.5],
            &format!("{{{}}}", FARMER_BRAIN.replace("Silent:1b,", "")),
        )
        .await?;
    lab.steps("settle", 5).await?;
    // The job site is claimed after the brain's random scans: poll in short chunks,
    // standing the villager back at the site, until the claim exists.
    let mut claimed = false;
    for _ in 0..60 {
        stand_at_site(lab).await?;
        let answers = lab
            .s
            .commands(&["data get entity @e[tag=m,limit=1] Brain.memories.\"minecraft:job_site\""])
            .await?;
        claimed = answers[0].contains("[I; ");
        if claimed {
            break;
        }
        lab.s.run_ticks("claiming the job site", 20).await?;
    }
    anyhow::ensure!(claimed, "the farmer never claimed the composter");

    // The first work check at the job site is open from the start and restocks a traded
    // offer at once. Wait for the first work, after which the next check is at least 300
    // ticks away (the server keeps no memory of it that a command could read).
    let mut worked = false;
    for _ in 0..100 {
        worked = lab
            .require_lines(from_summon, "first work", |line| {
                line.contains("entity.villager.work_farmer")
            })
            .is_ok();
        if worked {
            break;
        }
        stand_at_site(lab).await?;
        lab.s.run_ticks("waiting for the first work", 20).await?;
    }
    anyhow::ensure!(worked, "the farmer never worked at the composter");

    // Trade the offer out (four quick takes at 2 emeralds each).
    let from = lab.s.records().len();
    lab.interact("open", &farmer).await?;
    lab.steps("menu", 2).await?;
    let window = last_open_id(lab, from).unwrap_or(1);
    lab.s
        .session(ALPHA)?
        .send(&SelectTrade { item: VarInt(0) })
        .await?;
    lab.steps("selected", 2).await?;
    lab.s
        .click_step_handled(
            "take all",
            ALPHA,
            &plank_testkit::inventory_cases::blind(
                window,
                2,
                0,
                plank_protocol::packets::play::inventory::ClickType::QuickMove,
            ),
        )
        .await?;
    lab.steps("taken", 3).await?;
    lab.s.close_menu("close", ALPHA, window).await?;
    lab.steps("closed", 2).await?;
    let saved = saved_farmer(lab).await?;
    anyhow::ensure!(
        keeps_bread_offer(&saved) && offer_int(&saved, "uses") == Some(4),
        "the fixed offer was not traded out: {:?}",
        key_lines(&saved, &["Offers"])
    );
    push(
        lab,
        "saved after trades",
        key_lines(&saved, &["Xp", "Offers", "RestocksToday"]),
    );

    // Reopen with the offer sold out and leave the menu open: the brain restock at the
    // job site must reach the open menu (uses 0, demand 4) as an offers packet.
    stand_at_site(lab).await?;
    // Officially a teleport ends an open trade, so walls, not teleports, keep the farmer
    // at its post while the menu is open (it wanders, and the job site check asks for it
    // within reach).
    lab.cmds(&[
        "fill 1 -60 3 1 -59 3 minecraft:barrier",
        "fill 3 -60 3 3 -59 3 minecraft:barrier",
        "fill 2 -60 4 2 -59 4 minecraft:barrier",
        "setblock 2 -59 2 minecraft:barrier",
    ])
    .await?;
    let reopened = lab.s.records().len();
    lab.interact("reopen", &farmer).await?;
    lab.steps("reopened menu", 2).await?;
    let mut restocked = false;
    for _ in 0..60 {
        lab.s.run_ticks("waiting for the restock", 20).await?;
        let saved = saved_farmer(lab).await?;
        // Zero uses are omitted from the saved offer, like the codec's default.
        if keeps_bread_offer(&saved)
            && offer_int(&saved, "uses").unwrap_or(0) == 0
            && saved.int("RestocksToday") == Some(1)
        {
            restocked = true;
            break;
        }
    }
    if !restocked {
        let saved = saved_farmer(lab).await?;
        anyhow::bail!(
            "the farmer never restocked at its job site with the menu open: {:?}",
            key_lines(&saved, &["Offers", "RestocksToday", "LastRestock", "Pos"])
        );
    }
    lab.steps("restock notices", 2).await?;
    let mut lines = offers_since(lab, reopened);
    lines.sort();
    push(lab, "offers at reopen and restock", lines);
    if let Some(id) = last_open_id(lab, reopened) {
        lab.s.close_menu("close after restock", ALPHA, id).await?;
    }
    lab.steps("closed after restock", 2).await?;
    let saved = saved_farmer(lab).await?;
    push(
        lab,
        "saved after restock",
        key_lines(&saved, &["Xp", "Offers", "RestocksToday"]),
    );
    // Without a demand here, the wait below would end before the new day did anything.
    anyhow::ensure!(
        keeps_bread_offer(&saved)
            && offer_int(&saved, "uses").unwrap_or(0) == 0
            && offer_int(&saved, "demand").unwrap_or(0) > 0
            && saved.int("RestocksToday") == Some(1),
        "the restock is not counted with its demand: {:?}",
        key_lines(&saved, &["Offers"])
    );

    // Idle across the next day (day 5): with one restock used yesterday, the new-day
    // catch-up drops the demand back by maxUses and resets the count, with no trades.
    stand_at_site(lab).await?;
    lab.cmd("time set 124000").await?;
    let mut caught_up = false;
    for _ in 0..60 {
        stand_at_site(lab).await?;
        lab.s.run_ticks("waiting for the idle day", 20).await?;
        let saved = saved_farmer(lab).await?;
        if keeps_bread_offer(&saved)
            && offer_int(&saved, "demand").unwrap_or(0) == 0
            && saved.int("RestocksToday").unwrap_or(-1) == 0
            && saved.compound("Brain").is_some()
        {
            // The demand field is omitted at zero; require the day's work check to have
            // run (the restock count reset is the catch-up's own mark).
            caught_up = true;
            break;
        }
    }
    anyhow::ensure!(caught_up, "the idle day never caught the demand up");
    let saved = saved_farmer(lab).await?;
    push(
        lab,
        "saved after the idle day",
        key_lines(&saved, &["Xp", "Offers", "RestocksToday"]),
    );
    Ok(())
}

// =============================================================================================
// Sleeping villager
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sleeping_trade() {
    differential("trades_sleeping", |lab| Box::pin(sleeping_trade_body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn sleeping_trade_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "trades_sleeping_26_4", |lab| {
        Box::pin(sleeping_trade_body(lab))
    });
}

async fn sleeping_trade_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "time set 1000",
        "setblock 4 -60 0 minecraft:red_bed[part=head,facing=north]",
        "setblock 4 -60 1 minecraft:red_bed[part=foot,facing=north]",
        "setblock 2 -60 3 minecraft:lectern",
    ])
    .await?;
    let librarian = "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,\
         VillagerData:{type:\"minecraft:plains\",profession:\"minecraft:librarian\",level:1},\
         VillagerDataFinalized:1b,Xp:1,\
         Offers:{Recipes:[{buy:{id:\"minecraft:emerald\",count:2},\
         sell:{id:\"minecraft:bread\",count:3},maxUses:4,xp:2,priceMultiplier:0.05f}]}}";
    let farmer = lab
        .summon("librarian", "villager", [3.5, -60.0, 2.5], librarian)
        .await?;
    lab.steps("settle", 5).await?;
    // Claim the bed and the job site in short chunks, like the villages sleep scenario.
    let mut bed = None;
    for _ in 0..40 {
        let answers = lab
            .s
            .commands(&[
                "data get entity @e[tag=m,limit=1] Brain.memories.\"minecraft:home\"",
                "data get entity @e[tag=m,limit=1] Brain.memories.\"minecraft:job_site\"",
            ])
            .await?;
        bed = int_array(&answers[0]);
        if bed.is_some() && answers[1].contains("[I; ") {
            break;
        }
        lab.s.run_ticks("morning claims", 20).await?;
    }
    let Some(bed) = bed else {
        anyhow::bail!("the villager never claimed a bed in the morning");
    };
    lab.cmd(&format!(
        "tp @e[tag=m,limit=1] {}.5 {} {}.5",
        bed[0] - 1,
        bed[1],
        bed[2]
    ))
    .await?;
    lab.cmd("time set 13000").await?;
    // Sleep is sampled from the saved brain memory (as in the villages sleep scenario's
    // poll): the lying pose's rendering is packet-id based and version-keyed in the lab.
    let mut slept = false;
    for _ in 0..60 {
        lab.s.run_ticks("evening", 20).await?;
        let saved = saved_farmer(lab).await?;
        slept = saved
            .compound("Brain")
            .and_then(|brain| brain.compound("memories"))
            .is_some_and(|memories| memories.get("minecraft:last_slept").is_some());
        if slept {
            break;
        }
    }
    anyhow::ensure!(
        slept,
        "the villager never lay down: no sleeping interaction to try"
    );
    lab.s.run_ticks("settle in bed", 60).await?;

    // Right-clicking the sleeper opens nothing and generates nothing.
    let attempt = lab.s.records().len();
    lab.interact("try the sleeper", &farmer).await?;
    lab.steps("sleeper answered", 3).await?;
    anyhow::ensure!(
        last_open_id(lab, attempt).is_none(),
        "a merchant screen opened for a sleeping villager"
    );

    // Control: after waking, the same right-click opens the screen with the offers.
    lab.cmd("time set 1000").await?;
    let mut opened = false;
    for _ in 0..10 {
        let mark = lab.s.records().len();
        lab.interact("try the woken", &farmer).await?;
        lab.steps("woken answered", 3).await?;
        if let Some(id) = last_open_id(lab, mark) {
            opened = true;
            lab.s.close_menu("close woken", ALPHA, id).await?;
            break;
        }
        lab.s.run_ticks("waking up", 20).await?;
    }
    anyhow::ensure!(
        opened,
        "the woken villager never opened its merchant screen"
    );
    let mut lines = offers_since(lab, attempt);
    lines.sort();
    push(lab, "offers around the sleeper attempts", lines);
    let saved = saved_farmer(lab).await?;
    anyhow::ensure!(
        keeps_bread_offer(&saved),
        "the librarian lost its fixed offer: {:?}",
        key_lines(&saved, &["Offers"])
    );
    push(
        lab,
        "saved librarian",
        key_lines(&saved, &["VillagerData", "Xp", "Offers", "RestocksToday"]),
    );
    Ok(())
}

// =============================================================================================
// Special prices
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn special_prices() {
    differential("trades_special_prices", |lab| {
        Box::pin(special_prices_body(lab))
    });
}

async fn special_prices_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("time set 1000").await?;
    let owner = plank_testkit::tick_cases::owner_snbt(ALPHA);
    // Reputation 132 (major positive 20 -> 100, minor positive 25, trading 7) discounts
    // floor(132 * 0.05) = 6; hero of the village (amplifier 0) discounts max(floor(0.3 * 2), 1) = 1.
    let gossiped = lab
        .summon(
            "gossiped",
            "villager",
            [3.5, -60.0, 2.5],
            &farmer_nbt(&format!(
                ",Gossips:[{{Target:{owner},Type:\"major_positive\",Value:20}},\
             {{Target:{owner},Type:\"minor_positive\",Value:25}},\
             {{Target:{owner},Type:\"trading\",Value:7}}]"
            )),
        )
        .await?;
    let plain = lab
        .summon("plain", "villager", [7.5, -60.0, 2.5], &farmer_nbt(""))
        .await?;
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    lab.interact("open plain", &plain).await?;
    lab.steps("plain menu", 2).await?;
    if let Some(id) = last_open_id(lab, from) {
        lab.s.close_menu("close plain", ALPHA, id).await?;
    }
    lab.cmd("effect give Alpha minecraft:hero_of_the_village 1000 0")
        .await?;
    let hero_from = lab.s.records().len();
    lab.interact("open hero", &plain).await?;
    lab.steps("hero menu", 2).await?;
    if let Some(id) = last_open_id(lab, hero_from) {
        lab.s.close_menu("close hero", ALPHA, id).await?;
    }
    lab.interact("open gossiped", &gossiped).await?;
    lab.steps("gossiped menu", 2).await?;
    let mut lines = offers_since(lab, from);
    lines.sort();
    push(lab, "offers", lines);
    Ok(())
}

// =============================================================================================
// Witnessed kill while trading (leftover 2)
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn witnessed_kill_prices() {
    differential("trades_witnessed_kill", |lab| {
        Box::pin(witnessed_kill_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn witnessed_kill_prices_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "trades_witnessed_kill_26_4", |lab| {
        Box::pin(witnessed_kill_body(lab))
    });
}

/// The player trades with a witness (reputation 0, multiplier 0.2, special 0), then
/// kills the neighbouring villager in its sight: `onReputationEventFrom(VILLAGER_KILLED)`
/// adds major-negative gossip (reputation -125) and, the source being the trading
/// player, refreshes the special prices to -floor(-125 * 0.2) = +25 in a resent offers
/// packet.
async fn witnessed_kill_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&["time set 1000", "gamemode survival Alpha"])
        .await?;
    // Unemployed on purpose: a profession without a claimed job site is reset by the
    // brain (clearing the offers) long before the kill.
    let witness_nbt = "{Tags:[\"w\"],PersistenceRequired:1b,Silent:1b,\
        VillagerData:{type:\"minecraft:plains\",profession:\"minecraft:none\",level:1},\
        VillagerDataFinalized:1b,Xp:0,\
        Offers:{Recipes:[{buy:{id:\"minecraft:emerald\",count:2},\
        sell:{id:\"minecraft:bread\",count:3},maxUses:4,xp:2,priceMultiplier:0.2f}]}}";
    let witness = lab
        .summon("witness", "villager", [3.5, -60.0, 2.5], witness_nbt)
        .await?;
    let victim = lab
        .summon(
            "victim",
            "villager",
            [5.5, -60.0, 2.5],
            // Brain-active: the dead villager's own nearest-visible memory is what
            // `tellWitnessesThatIWasMurdered` reads, so it must see the witness first.
            "{Tags:[\"v\"],PersistenceRequired:1b,Silent:1b,Health:1f}",
        )
        .await?;
    // Let the witness's brain register the victim as visible, then stand it beside the
    // player again (its brain may have strolled off during the settle).
    lab.steps("settle", 30).await?;
    lab.cmd("tp @e[tag=w,limit=1] 2.5 -60 0.5").await?;
    lab.cmd("tp @e[tag=v,limit=1] 5.5 -60 2.5").await?;
    lab.steps("witness back", 3).await?;
    let from = lab.s.records().len();
    lab.interact("open witness", &witness).await?;
    lab.steps("menu", 2).await?;
    anyhow::ensure!(
        last_open_id(lab, from).is_some(),
        "the witness's merchant screen never opened"
    );
    lab.cmd("tp Alpha 5.5 -60 4.5 0 0").await?;
    lab.attack("kill the neighbour", &victim).await?;
    // The resent offers packet carries the witnessed-kill price (special +25).
    let mut refreshed = false;
    for _ in 0..40 {
        lab.steps("after the kill", 3).await?;
        refreshed = offers_since(lab, from)
            .iter()
            .any(|line| line.contains("special=25"));
        if refreshed {
            break;
        }
    }
    anyhow::ensure!(
        refreshed,
        "no offers packet with the witnessed-kill prices arrived"
    );
    let mut lines = offers_since(lab, from);
    lines.sort();
    push(lab, "offers", lines);
    let saved = saved_with_tag(lab, "w").await?;
    let mut lines = Vec::new();
    for entity in &saved {
        lines.extend(key_lines(entity, &["Xp", "Offers"]));
        if let Some(gossips) = gossips_field(entity) {
            lines.push(gossips);
        }
    }
    lines.sort();
    push(lab, "saved witness", lines);
    Ok(())
}

// =============================================================================================
// Fresh offers against the 26.4 trade data
// =============================================================================================

/// A fresh villager (no offers yet) of `profession` at `level`, plains type.
fn fresh_villager(profession: &str, level: i32) -> String {
    format!(
        "{{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,\
         VillagerData:{{type:\"minecraft:plains\",profession:\"minecraft:{profession}\",level:{level}}},\
         VillagerDataFinalized:1b,Xp:0}}"
    )
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn fresh_offers_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "trades_fresh_offers_26_4", |lab| {
        Box::pin(fresh_offers_26_4_body(lab))
    });
}

/// Opens each fresh merchant once and compares the offers its menu generated: the level-4
/// farmer always offers both level-4 trades (the cake at one emerald in 26.4, three in
/// 26.3), the level-1 weaponsmith offers two of its three level-1 trades (the enchanted
/// iron sword at three uses in 26.4, twelve in 26.3), the level-1 librarian is a control
/// whose trades did not change, and the wandering trader draws five from the common pool
/// that gained the icicle and ice crystal trades in 26.4.
async fn fresh_offers_26_4_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("time set 1000").await?;
    let cases: [(&str, &str, String, f64); 4] = [
        ("farmer4", "villager", fresh_villager("farmer", 4), 3.5),
        (
            "weaponsmith1",
            "villager",
            fresh_villager("weaponsmith", 1),
            7.5,
        ),
        (
            "librarian1",
            "villager",
            fresh_villager("librarian", 1),
            11.5,
        ),
        (
            "trader",
            "wandering_trader",
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}".to_owned(),
            15.5,
        ),
    ];
    let mut merchants = Vec::new();
    for (label, entity, nbt, x) in &cases {
        let merchant = lab.summon(label, entity, [*x, -60.0, 2.5], nbt).await?;
        merchants.push((label, merchant, *x));
    }
    lab.steps("settle", 3).await?;
    for (label, merchant, x) in &merchants {
        // Stand Alpha beside this merchant: the interact packet is answered only in reach.
        lab.cmd(&format!("tp Alpha {} -60 0.5 0 0", x - 2.0))
            .await?;
        let from = lab.s.records().len();
        lab.interact(&format!("open {label}"), merchant).await?;
        lab.steps(&format!("{label} menu"), 2).await?;
        let mut lines = offers_since(lab, from);
        anyhow::ensure!(
            !lines.is_empty(),
            "no offers packet arrived for the fresh {label}"
        );
        lines.sort();
        let lines: Vec<String> = lines
            .into_iter()
            .map(|line| format!("{label}: {line}"))
            .collect();
        push(lab, &format!("fresh {label} offers"), lines);
        if let Some(id) = last_open_id(lab, from) {
            lab.s
                .close_menu(&format!("close {label}"), ALPHA, id)
                .await?;
        }
    }
    Ok(())
}
