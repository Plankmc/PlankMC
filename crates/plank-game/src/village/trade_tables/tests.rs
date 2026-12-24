//! Tests for the TR trade tables and offer generation (M11e TR).
//!
//! `m11e_tr_trade_digest` replays the 300 oracle cases of `m11e_trade.digest` (15 registered
//! professions x 5 levels x 4 seeds) and compares the canonical line's hash. The other tests
//! pin the data shape, the codec round trip, pricing and the Paper hooks.

use std::fmt::Write as _;

use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use sha2::{Digest, Sha256};

use super::data::{TagRegistry, TagSet, decode as decode_data, decode_installed, trade_data};
use super::generate::{MerchantInfo, add_offers_from, create_offer};
use crate::exploration::{ExplorationMapRequest, ExplorationMaps, NoExplorationMaps};
use crate::hooks::recording::Call;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{HookId, NoHooks, Scope, VillagerReplenishTrade};
use crate::loot::random::{LegacyRandom, RandomSource, Xoroshiro};
use crate::village::offers::{ItemCost, MerchantOffers, Offer};

const SCOPE: Scope = Scope::level("minecraft:overworld");

/// The digest, embedded: header comments then `<profession> <level> seed=<seed> <hash>`.
const TRADE_DIGEST: &str = include_str!("../../entity/ai/testdata/m11e_trade.digest");

fn info() -> MerchantInfo<'static> {
    MerchantInfo {
        entity: 1,
        profession: 0,
        level: 1,
        villager_type: "minecraft:plains",
        origin: plank_types::BlockPos::new(0, 0, 0),
    }
}

fn sha16(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::new();
    for byte in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// `Long.toHexString`: unsigned, lowercase, no padding.
fn hex(value: i64) -> String {
    format!("{:x}", value.cast_unsigned())
}

/// `MobSupport.canon`: compounds with sorted keys, lists in order, scalars as vanilla
/// `Tag.toString`.
fn canonical(tag: &plank_nbt::Tag) -> String {
    use plank_nbt::Tag;
    match tag {
        Tag::Compound(compound) => {
            let mut keys: Vec<&str> = compound.iter().map(|(key, _)| key).collect();
            keys.sort_unstable();
            let entries: Vec<String> = keys
                .into_iter()
                .filter_map(|key| {
                    compound
                        .get(key)
                        .map(|value| format!("{key}:{}", canonical(value)))
                })
                .collect();
            format!("{{{}}}", entries.join(","))
        }
        Tag::List(list) => {
            let items: Vec<String> = list.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        Tag::Byte(value) => format!("{value}b"),
        Tag::Short(value) => format!("{value}s"),
        Tag::Int(value) => format!("{value}"),
        Tag::Long(value) => format!("{value}L"),
        Tag::Float(value) => format!("{}f", java_float(*value)),
        Tag::Double(value) => format!("{}d", java_float_value(*value)),
        Tag::String(value) => {
            format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
        }
        Tag::ByteArray(values) => {
            let items: Vec<String> = values.iter().map(|value| format!("{value}b")).collect();
            format!("[B;{}]", items.join(","))
        }
        Tag::IntArray(values) => {
            let items: Vec<String> = values.iter().map(|value| format!("{value}")).collect();
            format!("[I;{}]", items.join(","))
        }
        Tag::LongArray(values) => {
            let items: Vec<String> = values.iter().map(|value| format!("{value}L")).collect();
            format!("[L;{}]", items.join(","))
        }
    }
}

/// `Float.toString`: the shortest round-tripping digits, plain between 1e-3 and 1e7,
/// computerized scientific notation otherwise, always with a fractional digit.
fn java_float(value: f32) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-Infinity" } else { "Infinity" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_owned();
    }
    let text = format!("{value}");
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.as_str()),
    };
    let (mantissa, exponent) = match rest.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().unwrap_or(0)),
        None => (rest, 0),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((int_part, frac_part)) => (int_part, frac_part),
        None => (mantissa, ""),
    };
    let mut digits = format!("{int_part}{frac_part}");
    let mut point = i32::try_from(int_part.len()).unwrap_or(0) + exponent;
    let leading = digits.chars().take_while(|digit| *digit == '0').count();
    digits.drain(..leading);
    point -= i32::try_from(leading).unwrap_or(0);
    while digits.ends_with('0') {
        digits.pop();
    }
    if digits.is_empty() {
        return format!("{sign}0.0");
    }
    let scientific = point - 1;
    if (-3..7).contains(&scientific) {
        if point <= 0 {
            format!(
                "{sign}0.{}{}",
                "0".repeat(usize::try_from(-point).unwrap_or(0)),
                digits
            )
        } else if usize::try_from(point).unwrap_or(0) >= digits.len() {
            format!(
                "{sign}{}{}.0",
                digits,
                "0".repeat(usize::try_from(point).unwrap_or(0) - digits.len())
            )
        } else {
            let point = usize::try_from(point).unwrap_or(0);
            format!("{sign}{}.{}", &digits[..point], &digits[point..])
        }
    } else {
        let mantissa = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            format!("{digits}.0")
        };
        format!("{sign}{mantissa}E{scientific}")
    }
}

/// `Double.toString` for the values the digest could hold (no double appears today).
#[allow(clippy::float_cmp, reason = "the comparison is an exact round trip")]
fn java_float_value(value: f64) -> String {
    #[allow(clippy::cast_possible_truncation, reason = "a digest value is a float")]
    let narrowed = value as f32;
    if f64::from(narrowed) == value {
        java_float(narrowed)
    } else {
        let text = format!("{value}");
        if text.contains('.') {
            text
        } else {
            format!("{text}.0")
        }
    }
}

/// The G line of one digest case.
fn trade_line(profession: &str, level: i32, seed: i64) -> String {
    let data = trade_data();
    let (set, stream, offers, after) = match data.profession_trade_set(profession, level) {
        None => {
            let mut random = LegacyRandom::new(seed);
            let after = random.next_long();
            ("-".to_owned(), "level".to_owned(), Vec::new(), after)
        }
        Some(set_id) => {
            let set = data.trade_set(set_id);
            let sequence = set.and_then(|set| set.random_sequence.clone());
            let stream = sequence.unwrap_or_else(|| "level".to_owned());
            let mut random = Xoroshiro::new(seed);
            let mut merchant = info();
            merchant.level = level;
            let offers = add_offers_from(
                data,
                set_id,
                &merchant,
                &mut random,
                &NoHooks,
                SCOPE,
                &NoExplorationMaps,
            );
            let after = random.next_long();
            (set_id.to_owned(), stream, offers, after)
        }
    };
    let mut line = format!(
        "G {profession} {level} seed={seed} set={set} stream={stream} injectedSeed={seed} offers={} data=",
        offers.len()
    );
    for (index, offer) in offers.iter().enumerate() {
        if index > 0 {
            line.push(';');
        }
        line.push_str(&canonical(&plank_nbt::Tag::Compound(
            offer.to_nbt().expect("the offer encodes"),
        )));
    }
    let _ = write!(line, " after={}", hex(after));
    line
}

#[test]
fn m11e_tr_trade_digest() {
    let mut checked = 0;
    for entry in TRADE_DIGEST.lines() {
        if entry.starts_with('#') || entry.trim().is_empty() {
            continue;
        }
        let mut parts = entry.split(' ');
        assert_eq!(parts.next(), Some("G"), "{entry}");
        let profession = parts.next().unwrap_or("");
        let level: i32 = parts.next().unwrap_or("0").parse().unwrap_or(0);
        let seed: i64 = parts
            .next()
            .unwrap_or("seed=0")
            .trim_start_matches("seed=")
            .parse()
            .unwrap_or(0);
        let expected = parts.next().unwrap_or("");
        let line = trade_line(profession, level, seed);
        assert_eq!(
            sha16(&line),
            expected,
            "{profession} {level} seed={seed}:\n{line}"
        );
        checked += 1;
    }
    assert_eq!(checked, 300, "every digest case is replayed");
}

#[test]
fn m11e_tr_data_shape() {
    let data = trade_data();
    assert_eq!(data.trades(), 391);
    assert_eq!(data.sets(), 68);
    for profession in [
        "armorer",
        "butcher",
        "cartographer",
        "cleric",
        "farmer",
        "fisherman",
        "fletcher",
        "leatherworker",
        "librarian",
        "mason",
        "shepherd",
        "toolsmith",
        "weaponsmith",
    ] {
        for level in 1..=5 {
            let set = data
                .profession_trade_set(profession, level)
                .unwrap_or_else(|| panic!("{profession} has no level {level}"));
            let pool = data.trade_set(set).expect("a known set");
            assert!(!pool.trades.names().is_empty(), "{set} has an empty pool");
            for id in pool.trades.names() {
                assert!(data.trade(id).is_some(), "{set} names unknown trade {id}");
            }
        }
    }
    assert!(data.profession_trade_set("none", 1).is_none());
    assert!(data.profession_trade_set("nitwit", 5).is_none());
    for set in data.wandering_trader_trade_sets() {
        assert!(data.trade_set(set).is_some(), "{set}");
    }
    // Nested tags expand in file order: the smith tags start with the common smith pool.
    let armorer = data.tag_contents("minecraft:armorer/level_1");
    assert!(armorer.len() > 4);
    assert!(armorer.contains(&"minecraft:armorer/1/emerald_iron_boots"));
}

#[test]
fn m11e_tr_offer_codec_round_trips() {
    let mut random = Xoroshiro::new(7);
    let offers = add_offers_from(
        trade_data(),
        "minecraft:librarian/level_1",
        &info(),
        &mut random,
        &NoHooks,
        SCOPE,
        &NoExplorationMaps,
    );
    assert!(!offers.is_empty());
    for offer in &offers {
        let compound = offer.to_nbt().expect("the offer encodes");
        let decoded = Offer::from_nbt(&compound).expect("the offer decodes");
        assert_eq!(&decoded, offer);
    }
    let mut stored = plank_nbt::Compound::new();
    let mut offers_nbt = plank_nbt::Compound::new();
    offers_nbt.insert("PaperFuture", "kept");
    let recipes: Vec<plank_nbt::Tag> = offers
        .iter()
        .map(|offer| plank_nbt::Tag::Compound(offer.to_nbt().expect("the offer encodes")))
        .collect();
    offers_nbt.insert("Recipes", plank_nbt::Tag::List(recipes));
    stored.insert("Offers", offers_nbt);
    let merchant = MerchantOffers::from_nbt(&stored).expect("the Offers key");
    assert_eq!(merchant.len(), offers.len());
    let mut written = plank_nbt::Compound::new();
    merchant.write(&mut written);
    let written_offers = written.compound("Offers").expect("the Offers key");
    assert_eq!(written_offers.string("PaperFuture"), Some("kept"));
    let reread = MerchantOffers::from_nbt(&written).expect("the Offers key");
    assert_eq!(reread.recipes(), merchant.recipes());
    // An empty list writes no Recipes key.
    let empty_merchant = MerchantOffers::new();
    let mut empty = plank_nbt::Compound::new();
    empty_merchant.write(&mut empty);
    let offers_key = empty.compound("Offers").expect("the Offers key");
    assert!(!offers_key.contains_key("Recipes"));
}

#[test]
fn m11e_tr_modified_price_and_uses() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let buy = ItemCost::simple(ItemId::from_name("minecraft:emerald").unwrap(), 10);
    let mut offer = Offer::new(
        buy,
        None,
        ItemStack::of(ItemId::from_name("minecraft:bread").unwrap(), 1),
        12,
        1,
        0.05,
    );
    assert_eq!(offer.modified_cost_count(&offer.base_cost_a), 10);
    offer.demand = 4;
    // floor(10 * 4 * 0.05) = 2.
    assert_eq!(offer.modified_cost_count(&offer.base_cost_a), 12);
    offer.special_price_diff = -3;
    assert_eq!(offer.modified_cost_count(&offer.base_cost_a), 9);
    // The clamp keeps at least one...
    offer.special_price_diff = -100;
    assert_eq!(offer.modified_cost_count(&offer.base_cost_a), 1);
    // ...and at most a stack.
    offer.special_price_diff = 100;
    assert_eq!(
        offer.modified_cost_count(&offer.base_cost_a),
        offer.base_cost_a.stack.max_stack_size()
    );
    // Demand: uses - (maxUses - uses).
    offer.demand = 0;
    offer.uses = 5;
    offer.update_demand();
    assert_eq!(offer.demand, 5 - (12 - 5));
    assert!(offer.needs_restock());
    assert!(!offer.is_out_of_stock());
    offer.uses = 12;
    assert!(offer.is_out_of_stock());
    offer.reset_uses();
    assert_eq!(offer.uses, 0);
}

#[test]
fn m11e_tr_acquire_hook_cancels_without_extra_draws() {
    let data = trade_data();
    let set = "minecraft:armorer/level_1";
    let mut plain = Xoroshiro::new(3);
    let allowed = add_offers_from(
        data,
        set,
        &info(),
        &mut plain,
        &NoHooks,
        SCOPE,
        &NoExplorationMaps,
    );
    let plain_after = plain.next_long();

    let hooks = RecordingHooks::new();
    hooks.answer(HookId::VillagerAcquireTrade, Answer::Cancel);
    let mut cancelled = Xoroshiro::new(3);
    let dropped = add_offers_from(
        data,
        set,
        &info(),
        &mut cancelled,
        &hooks,
        SCOPE,
        &NoExplorationMaps,
    );
    let cancelled_after = cancelled.next_long();

    assert!(dropped.is_empty(), "every acquired offer was cancelled");
    assert_eq!(plain_after, cancelled_after, "a cancel draws nothing extra");
    assert!(!allowed.is_empty());
    let calls = hooks.calls_of(HookId::VillagerAcquireTrade);
    assert_eq!(calls.len(), allowed.len());
    let pool_len = data.trade_set(set).expect("the set").trades.names().len();
    match calls[0].clone() {
        Call::VillagerAcquireTrade(scope, event) => {
            assert_eq!(scope, SCOPE);
            assert_eq!(event.villager, 1);
            assert_eq!(event.profession, 0);
            assert_eq!(event.level, 1);
            assert!((0..i32::try_from(pool_len).unwrap()).contains(&event.trade));
        }
        other => panic!("unexpected call {other:?}"),
    }
}

#[test]
fn m11e_tr_restock_hook() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let buy = ItemCost::simple(ItemId::from_name("minecraft:emerald").unwrap(), 1);
    let result = ItemStack::of(ItemId::from_name("minecraft:bread").unwrap(), 1);
    let mut offers = MerchantOffers::new();
    offers.push(Offer::new(buy, None, result, 12, 1, 0.0));
    for inner in offers.offers_mut() {
        inner.uses = 7;
    }

    let hooks = RecordingHooks::new();
    hooks.answer(HookId::VillagerReplenishTrade, Answer::Cancel);
    offers.restock(&hooks, SCOPE, 4);
    assert_eq!(offers.offers().next().map(|offer| offer.uses), Some(7));
    let calls = hooks.calls_of(HookId::VillagerReplenishTrade);
    assert_eq!(calls.len(), 1);
    match calls[0].clone() {
        Call::VillagerReplenishTrade(scope, event) => {
            assert_eq!(scope, SCOPE);
            assert_eq!(
                event,
                VillagerReplenishTrade {
                    villager: 4,
                    offer: 0,
                    uses: 7,
                }
            );
        }
        other => panic!("unexpected call {other:?}"),
    }

    offers.restock(&NoHooks, SCOPE, 4);
    assert_eq!(offers.offers().next().map(|offer| offer.uses), Some(0));
}

/// T7: Paper's replenish event only gates the reset on cancellation — a `Modify` answer
/// (the deprecated bonus) still resets the uses in full.
#[test]
fn m11e_tr_restock_modify_resets_the_uses() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let buy = ItemCost::simple(ItemId::from_name("minecraft:emerald").unwrap(), 1);
    let result = ItemStack::of(ItemId::from_name("minecraft:bread").unwrap(), 1);
    let mut offers = MerchantOffers::new();
    offers.push(Offer::new(buy, None, result, 12, 1, 0.0));
    offers.offers_mut().next().unwrap().uses = 7;

    let hooks = RecordingHooks::new();
    hooks.answer(HookId::VillagerReplenishTrade, Answer::Int(2));
    offers.restock(&hooks, SCOPE, 4);
    assert_eq!(
        offers.offers().next().map(|offer| offer.uses),
        Some(0),
        "a Modify answer is not a cancel: the uses reset, the bonus is ignored"
    );
}

#[test]
fn m11e_tr_wandering_trader_sets_generate() {
    let data = trade_data();
    for seed in 0..4 {
        let mut total = 0;
        for set_id in data.wandering_trader_trade_sets() {
            let set = data.trade_set(set_id).expect("a wandering trader set");
            let mut probe = Xoroshiro::new(seed);
            let amount = set.amount.get(&mut probe);
            let mut random = Xoroshiro::new(seed);
            let offers = add_offers_from(
                data,
                set_id,
                &info(),
                &mut random,
                &NoHooks,
                SCOPE,
                &NoExplorationMaps,
            );
            assert_eq!(
                i32::try_from(offers.len()).unwrap(),
                amount,
                "{set_id} seed {seed} generates every offer"
            );
            total += offers.len();
        }
        assert!(total > 0, "seed {seed} generated no offer");
    }
}

#[test]
fn m11e_tr_empty_pool_and_failed_offers() {
    plank_mojang::testing::install_registries().expect("official server jar");
    // A small synthetic document: an empty pool and a pool whose only trade is discarded.
    let json = r##"{
        "tags": {
            "minecraft:synthetic/empty": [],
            "minecraft:synthetic/discard": ["minecraft:synthetic/trade_discard"]
        },
        "trade_sets": {
            "minecraft:synthetic/empty": {"amount": 3, "trades": "#minecraft:synthetic/empty", "random_sequence": "minecraft:synthetic/empty"},
            "minecraft:synthetic/discard": {"amount": 3, "trades": "#minecraft:synthetic/discard", "random_sequence": "minecraft:synthetic/discard"}
        },
        "trades": {
            "minecraft:synthetic/trade_discard": {
                "wants": {"id": "minecraft:emerald"},
                "gives": {"id": "minecraft:bread"},
                "given_item_modifier": {"type": "minecraft:filtered", "item_filter": {"items": "minecraft:stone"}, "on_fail": {"type": "minecraft:discard"}}
            }
        }
    }"##;
    let data = decode_data(json).expect("the synthetic data decodes");
    let mut empty = Xoroshiro::new(0);
    assert!(
        add_offers_from(
            &data,
            "minecraft:synthetic/empty",
            &info(),
            &mut empty,
            &NoHooks,
            SCOPE,
            &NoExplorationMaps
        )
        .is_empty()
    );
    // No member, no draw beyond the amount (a constant).
    assert_eq!(empty.next_long(), Xoroshiro::new(0).next_long());
    let mut discard = Xoroshiro::new(0);
    assert!(
        add_offers_from(
            &data,
            "minecraft:synthetic/discard",
            &info(),
            &mut discard,
            &NoHooks,
            SCOPE,
            &NoExplorationMaps
        )
        .is_empty()
    );
    // One index draw, then the trade's discard; the pool empties after one round.
    let mut expected = Xoroshiro::new(0);
    expected.next_int_bounded(1);
    assert_eq!(discard.next_long(), expected.next_long());
}

#[test]
fn m11e_tr_unknown_tag_resolves_empty() {
    let set = TagSet::decode(
        &serde_json::json!("#minecraft:not_a_villager_trade_tag"),
        TagRegistry::VillagerTrade,
    )
    .expect("a tag");
    assert!(set.names().is_empty());
}

fn item(name: &str) -> ItemId {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemId::from_name(name).unwrap()
}

#[test]
fn m11e_tr_allow_duplicates_draws_one_index_per_round() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let json = r##"{
        "tags": {"minecraft:synthetic/dup": ["minecraft:synthetic/trade_one"]},
        "trade_sets": {"minecraft:synthetic/dup": {"amount": 3, "trades": "#minecraft:synthetic/dup", "allow_duplicates": true}},
        "trades": {"minecraft:synthetic/trade_one": {"wants": {"id": "minecraft:emerald"}, "gives": {"id": "minecraft:bread"}}}
    }"##;
    let data = decode_data(json).expect("the synthetic data decodes");
    let mut random = Xoroshiro::new(5);
    let offers = add_offers_from(
        &data,
        "minecraft:synthetic/dup",
        &info(),
        &mut random,
        &NoHooks,
        SCOPE,
        &NoExplorationMaps,
    );
    assert_eq!(offers.len(), 3, "the same trade is offered three times");
    let mut expected = Xoroshiro::new(5);
    for _ in 0..3 {
        expected.next_int_bounded(1);
    }
    assert_eq!(random.next_long(), expected.next_long());
}

#[test]
fn m11e_tr_wants_components_round_trip() {
    let data = trade_data();
    let trade = data
        .trade("minecraft:wandering_trader/water_bottle_emerald")
        .expect("the water bottle trade");
    let mut random = Xoroshiro::new(0);
    let offer = create_offer(trade, &info(), &mut random, &NoExplorationMaps)
        .expect("the trade gives an offer");
    assert!(
        !offer.base_cost_a.components.is_empty(),
        "the want keeps its potion component"
    );
    match offer.base_cost_a.stack.get(ComponentType::POTION_CONTENTS) {
        Some(ComponentValue::PotionContents(contents)) => {
            assert_eq!(
                contents.potion.map(plank_items::registry::Ref::name),
                Some("minecraft:water")
            );
        }
        other => panic!("the cost has no potion contents: {other:?}"),
    }
    let decoded = Offer::from_nbt(&offer.to_nbt().expect("encodes")).expect("decodes");
    assert_eq!(decoded, offer);
}

#[test]
fn m11e_tr_merchant_predicate_selects_variant() {
    let data = trade_data();
    let trade = data
        .trade("minecraft:cartographer/4/emerald_black_banner")
        .expect("the black banner trade");
    let mut plains = info();
    plains.villager_type = "minecraft:plains";
    let mut random = Xoroshiro::new(0);
    assert!(create_offer(trade, &plains, &mut random, &NoExplorationMaps).is_none());
    let mut swamp = info();
    swamp.villager_type = "minecraft:swamp";
    let mut random = Xoroshiro::new(0);
    assert!(create_offer(trade, &swamp, &mut random, &NoExplorationMaps).is_some());
}

#[test]
fn m11e_tr_exploration_map_asks_the_seam() {
    /// Records each request and, when `found`, marks the stack as the map creation would.
    #[derive(Debug)]
    struct TestMaps {
        found: bool,
        requests: std::cell::RefCell<Vec<Request>>,
    }

    /// One `exploration_map` request: the structures, the decoration, the zoom, the radius,
    /// whether starts are claimed and the origin.
    type Request = (Vec<String>, String, i8, i32, bool, plank_types::BlockPos);

    impl ExplorationMaps for TestMaps {
        fn make_map(&self, stack: &mut ItemStack, request: &ExplorationMapRequest<'_>) -> bool {
            self.requests.borrow_mut().push((
                request.structures.iter().map(|s| (*s).to_owned()).collect(),
                request.decoration.to_owned(),
                request.zoom,
                request.search_radius,
                request.skip_existing_chunks,
                request.origin,
            ));
            if self.found {
                stack.set(ComponentType::MAP_ID, ComponentValue::Int(7));
            }
            self.found
        }
    }

    plank_mojang::testing::install_registries().expect("official server jar");
    let json = r##"{
        "tags": {"minecraft:synthetic/maps": ["minecraft:synthetic/trade_map"]},
        "trade_sets": {"minecraft:synthetic/maps": {"amount": 1, "trades": "#minecraft:synthetic/maps"}},
        "trades": {"minecraft:synthetic/trade_map": {
            "wants": {"id": "minecraft:emerald"},
            "gives": {"id": "minecraft:compass"},
            "given_item_modifier": {"type": "minecraft:exploration_map", "destination": "#minecraft:on_jungle_pyramid_maps", "search_radius": 100}
        }}
    }"##;
    let data = decode_data(json).expect("the synthetic data decodes");
    let trade = data
        .trade("minecraft:synthetic/trade_map")
        .expect("the trade");
    let maps = TestMaps {
        found: true,
        requests: std::cell::RefCell::new(Vec::new()),
    };
    let mut random = Xoroshiro::new(0);
    let offer = create_offer(trade, &info(), &mut random, &maps).expect("the trade gives an offer");
    assert_eq!(offer.result.item(), item("minecraft:compass"));
    assert_eq!(
        offer.result.get(ComponentType::MAP_ID),
        Some(&ComponentValue::Int(7))
    );
    let requests = maps.requests.borrow();
    let (structures, decoration, zoom, radius, skip, origin) = &requests[0];
    assert_eq!(structures, &["minecraft:jungle_pyramid"]);
    assert_eq!(decoration, "minecraft:mansion");
    assert_eq!(
        (*zoom, *radius, *skip, *origin),
        (2, 100, true, info().origin)
    );
    // With no map made the stack stays as the trade gave it.
    drop(requests);
    let maps = TestMaps {
        found: false,
        requests: std::cell::RefCell::new(Vec::new()),
    };
    let mut random = Xoroshiro::new(0);
    let offer = create_offer(trade, &info(), &mut random, &maps).expect("the trade gives an offer");
    assert_eq!(offer.result.item(), item("minecraft:compass"));
    assert!(offer.result.patch().is_empty());
}

#[test]
fn m11e_tr_satisfied_by_and_take() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let offer = Offer::new(
        ItemCost::simple(item("minecraft:emerald"), 2),
        Some(ItemCost::simple(item("minecraft:book"), 1)),
        ItemStack::of(item("minecraft:bread"), 1),
        12,
        1,
        0.0,
    );
    let mut emeralds = ItemStack::of(item("minecraft:emerald"), 2);
    let mut books = ItemStack::of(item("minecraft:book"), 1);
    assert!(offer.satisfied_by(&emeralds, &books));
    assert!(offer.take(&mut emeralds, &mut books));
    assert!(emeralds.is_empty());
    assert!(books.is_empty());
    let mut one = ItemStack::of(item("minecraft:emerald"), 1);
    let mut books = ItemStack::of(item("minecraft:book"), 1);
    assert!(!offer.satisfied_by(&one, &books));
    assert!(!offer.take(&mut one, &mut books));
    assert_eq!(one.count(), 1);
    // The second cost is required when the offer has one.
    let emeralds = ItemStack::of(item("minecraft:emerald"), 2);
    assert!(!offer.satisfied_by(&emeralds, &ItemStack::EMPTY));
}

/// MV-B2: the 26.4 trade registrations (cake one emerald, iron sword three uses, the
/// wandering trader's icicle and ice crystal) come from the 26.4 jar data; 26.3 keeps
/// its own values.
#[test]
fn mv_b2_trades_26_4() {
    use plank_data::{GameVersion, game_data};

    use super::int_provider::ContextIntProvider;

    let check = |version: GameVersion, patched: bool| {
        game_data::with_version(version, || {
            let data = trade_data();
            let cake = data.trade("minecraft:farmer/4/emerald_cake").unwrap();
            let sword = data
                .trade("minecraft:weaponsmith/1/emerald_enchanted_iron_sword")
                .unwrap();
            assert_eq!(
                cake.wants.count,
                ContextIntProvider::exactly(if patched { 1 } else { 3 })
            );
            assert_eq!(
                sword.max_uses,
                ContextIntProvider::exactly(if patched { 3 } else { 12 })
            );
            assert_eq!(
                data.trade("minecraft:wandering_trader/emerald_icicle")
                    .is_some(),
                patched
            );
            assert_eq!(
                data.trade("minecraft:wandering_trader/emerald_ice_crystal")
                    .is_some(),
                patched
            );
            let tag = data.tag_contents("minecraft:wandering_trader/common");
            if patched {
                let icicle = tag
                    .iter()
                    .position(|entry| *entry == "minecraft:wandering_trader/emerald_icicle")
                    .unwrap();
                assert_eq!(
                    tag[icicle - 1],
                    "minecraft:wandering_trader/emerald_sulfur_spike"
                );
                assert_eq!(
                    tag.last(),
                    Some(&"minecraft:wandering_trader/emerald_ice_crystal")
                );
            } else {
                assert!(!tag.contains(&"minecraft:wandering_trader/emerald_icicle"));
            }
        });
    };
    check(GameVersion::V26_3, false);
    check(GameVersion::V26_4, true);
}

/// The ids the loader read from one release's jar: its trade and trade set entries and
/// the same registries' listings from the same pass.
fn jar_listing(
    version: plank_data::GameVersion,
) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let release = plank_mojang::game_version(version.release_name()).expect("a listed release");
    let loaded = plank_mojang::testing::assets_for(release)
        .expect("official server jar")
        .registry_data()
        .expect("registry data");
    let listed = |registry: &str| {
        loaded
            .dynamic
            .iter()
            .find(|(name, _)| name == registry)
            .map_or_default(|(_, ids)| ids.clone())
    };
    (
        loaded
            .trades
            .trades
            .iter()
            .map(|(id, _)| id.clone())
            .collect(),
        loaded
            .trades
            .trade_sets
            .iter()
            .map(|(id, _)| id.clone())
            .collect(),
        listed("minecraft:villager_trade"),
        listed("minecraft:trade_set"),
    )
}

/// Sorted for a set comparison (the listing is in registry order, the entries by id).
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// The trades decoded from each release's jar: the counts and ids are the jar listing's
/// own (391 trades in 26.3, 393 in 26.4, 68 trade sets in both), one trade set and the
/// tag order it draws from keep their shape, a tag-driven pick generates the farmer's
/// level-4 offers at that release's cake price, and the 26.4-only icicle trade is present
/// only in 26.4. No embedded baseline remains to compare against: the listing and spot
/// values above are the jar's own, read through the installed tables.
#[test]
fn jar_trade_data_serves_both_versions() {
    use plank_data::GameVersion;

    use super::int_provider::ContextIntProvider;

    plank_mojang::testing::install_registries().expect("official server jar");
    for (version, expected_trades, cake_count) in
        [(GameVersion::V26_3, 391, 3), (GameVersion::V26_4, 393, 1)]
    {
        let (trade_ids, set_ids, listed_trades, listed_sets) = jar_listing(version);
        assert_eq!(
            listed_trades.len(),
            expected_trades,
            "{version} listed trades"
        );
        assert_eq!(listed_sets.len(), 68, "{version} listed trade sets");
        assert_eq!(sorted(trade_ids.clone()), sorted(listed_trades));
        assert_eq!(sorted(set_ids.clone()), sorted(listed_sets));
        let data = decode_installed(version).expect("the jar trades decode");
        assert_eq!(data.trades(), expected_trades, "{version} trades");
        assert_eq!(data.sets(), 68, "{version} trade sets");
        for id in &trade_ids {
            assert!(data.trade(id).is_some(), "{version} trade {id}");
        }
        for id in &set_ids {
            assert!(data.trade_set(id).is_some(), "{version} trade set {id}");
        }

        // One trade set whole, and the pool order its tag names.
        let set = data
            .trade_set("minecraft:farmer/level_4")
            .expect("the farmer level 4 set");
        assert_eq!(set.amount, ContextIntProvider::exactly(2));
        assert_eq!(
            set.random_sequence.as_deref(),
            Some("minecraft:trade_set/farmer/level_4")
        );
        assert!(!set.allow_duplicates);
        assert_eq!(
            set.trades.names_in(&data),
            [
                "minecraft:farmer/4/emerald_cake",
                "minecraft:farmer/4/emerald_suspicious_stew"
            ]
        );
        // A nested tag expands where it appears: the shared smith trade comes first in
        // the armorer's level-1 pool.
        let armorer = data.tag_contents("minecraft:armorer/level_1");
        assert_eq!(armorer[0], "minecraft:smith/1/coal_emerald");
        assert_eq!(armorer[1], "minecraft:armorer/1/emerald_iron_leggings");

        // The tag-driven pick: the level-4 pool always offers both trades, the cake at
        // this release's price.
        let mut random = Xoroshiro::new(0);
        let offers = add_offers_from(
            &data,
            "minecraft:farmer/level_4",
            &info(),
            &mut random,
            &NoHooks,
            SCOPE,
            &NoExplorationMaps,
        );
        assert_eq!(offers.len(), 2, "{version} farmer offers");
        let cake = offers
            .iter()
            .find(|offer| offer.result.item() == item("minecraft:cake"))
            .expect("the cake offer");
        assert_eq!(cake.base_cost_a.count, cake_count, "{version} cake price");

        // The wandering trader's icicle trade exists only in the 26.4 data.
        let icicle = data.trade("minecraft:wandering_trader/emerald_icicle");
        assert_eq!(icicle.is_some(), version == GameVersion::V26_4, "{version}");
        if let Some(icicle) = icicle {
            assert_eq!(icicle.gives.count, 2);
            assert_eq!(icicle.gives.item, item("minecraft:icicle"));
        }
    }
}
