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
//! * [`special_prices`]: gossip reputation and hero of the village discount the offers by
//!   the source's integer/float formula, compared in the offers packet.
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
use plank_protocol::packets::play::{MerchantOffers as OffersPacket, OpenScreen, SelectTrade};
use plank_protocol::types::VarInt;
use plank_protocol::{Decode, decode_exact};

use crate::differential_mobs::{ALPHA, Lab, Style, differential, preamble};
use crate::differential_villages::{key_lines, push, saved_with_tag};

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
        .click_step(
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
            // Known difference (ME): Paper throttles the trade-updated yes/no sound by the
            // ambient timer; Plank plays it from the menu's pending flag. Dropped from both.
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
