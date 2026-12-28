//! Tests for the merchant menu on the application side (M11e ME): opening the screen with
//! the offers packet, the trade selection, taking a result (experience, uses, level-up), the
//! Paper trade event's cancel and the close returning the payment.

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_game::entity::mob::kinds::villager::data::VillagerData;
use plank_game::hooks::{Decision, GameHooks, TradeChange};
use plank_game::menu::merchant::{SLOT_INPUT_1, SLOT_RESULT};
use plank_game::village::offers::{ItemCost, MerchantOffers, Offer};
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_ports::{ConnectionId, JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    self, ContainerClick, EntityEvent as EntityEventPacket, MerchantOffers as OffersPacket,
    OpenScreen, SelectTrade, ServerboundContainerClose,
};
use plank_protocol::types::{HashedStack, VarInt};
use plank_types::{BlockPos, Difficulty, GameProfile, TextComponent};

use super::*;
use crate::game::tests::{Channel, Recorder, install_hooks, pump, state_with};
use crate::game::{Inbound, ServerState};

const ALEX: ConnectionId = 1;

fn world() -> WorldInfo {
    // The transient world reads the synchronized world clocks from the jar.
    plank_mojang::testing::install_registries().expect("official server jar");
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    )
}

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

/// One simple offer: `buy` of `buy_count` for `sell` of `sell_count`.
fn offer(buy: (&str, i32), sell: (&str, i32), max_uses: i32, xp: i32) -> Offer {
    Offer::new(
        ItemCost::simple(ItemId::from_name(buy.0).unwrap(), buy.1),
        None,
        stack(sell.0, sell.1),
        max_uses,
        xp,
        0.0,
    )
}

fn offers(entries: Vec<Offer>) -> MerchantOffers {
    let mut list = MerchantOffers::new();
    for offer in entries {
        list.push(offer);
    }
    list
}

struct Game {
    state: ServerState,
    storage: Arc<plank_ports::testing::MemoryStorage>,
    channel: Channel,
    client: Recorder,
}

impl Game {
    fn new() -> Self {
        let (state, storage, channel) = state_with(2, |_| {}, world());
        let mut game = Self {
            state,
            storage,
            channel,
            client: Recorder::default(),
        };
        game.state.handle(
            Inbound::Join(JoinRequest {
                connection: ALEX,
                profile: GameProfile::offline("Alex"),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(game.client.clone()),
            }),
            Instant::now(),
        );
        game.ticks(2);
        game.take();
        game
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            pump(&mut self.state, &self.storage, &self.channel);
            self.state.tick(Instant::now());
        }
        pump(&mut self.state, &self.storage, &self.channel);
    }

    fn packet(&mut self, packet: play::Serverbound) {
        self.state.handle(
            Inbound::Packet {
                connection: ALEX,
                packet,
            },
            Instant::now(),
        );
    }

    fn take(&self) -> Vec<(i32, Bytes)> {
        let mut sent = self.client.0.lock().unwrap();
        sent.drain(..)
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = &bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    Some((id, Bytes::copy_from_slice(body)))
                }
                _ => None,
            })
            .collect()
    }

    fn open_id(&self) -> i32 {
        self.state.players[&ALEX]
            .inventory()
            .menus
            .open_menu()
            .unwrap()
            .container_id()
    }

    fn state_id(&self) -> i32 {
        self.state.players[&ALEX]
            .inventory()
            .menus
            .open_menu()
            .unwrap()
            .core
            .state_id()
    }

    fn set_item(&mut self, slot: usize, item: ItemStack) {
        self.state
            .players
            .get_mut(&ALEX)
            .unwrap()
            .inventory_mut()
            .items
            .set_stack(slot, item);
    }

    fn click(&mut self, slot: i16) {
        self.click_with(
            slot,
            plank_protocol::packets::play::inventory::ClickType::Pickup,
        );
    }

    fn quick_click(&mut self, slot: i16) {
        self.click_with(
            slot,
            plank_protocol::packets::play::inventory::ClickType::QuickMove,
        );
    }

    fn click_with(
        &mut self,
        slot: i16,
        input: plank_protocol::packets::play::inventory::ClickType,
    ) {
        let packet = ContainerClick {
            container_id: VarInt(self.open_id()),
            state_id: VarInt(self.state_id()),
            slot,
            button: 0,
            input,
            changed_slots: Vec::new(),
            carried: HashedStack::EMPTY,
        };
        self.packet(play::Serverbound::ContainerClick(packet));
    }

    fn close(&mut self) {
        self.packet(play::Serverbound::ContainerClose(
            ServerboundContainerClose {
                container_id: VarInt(self.open_id()),
            },
        ));
    }

    fn select(&mut self, index: i32) {
        self.packet(play::Serverbound::SelectTrade(SelectTrade {
            item: VarInt(index),
        }));
    }

    /// The player's total count of `item` across the 36 item slots.
    fn count(&self, item: &str) -> i32 {
        let wanted = ItemId::from_name(item).unwrap();
        let items = &self.state.players[&ALEX].inventory().items;
        (0..36)
            .filter_map(|slot| items.stack(slot))
            .filter(|stack| stack.item() == wanted)
            .map(|stack| stack.count())
            .sum()
    }
}

fn decode<T: Decode>(packets: &[(i32, Bytes)], id: i32) -> Vec<T> {
    packets
        .iter()
        .filter(|(i, _)| *i == id)
        .map(|(_, body)| {
            let mut bytes: &[u8] = body;
            T::decode(&mut bytes).unwrap()
        })
        .collect()
}

/// Summons a villager at the player's feet, gives it `list`, starts the trade and returns it.
fn summon_villager(game: &mut Game, list: MerchantOffers) -> i32 {
    let feet = game.state.players[&ALEX].pos();
    let id = game
        .state
        .summon_entity("minecraft:villager", feet, None)
        .unwrap();
    let player_id = game.state.players[&ALEX].entity_id();
    let villager = villager_state(&mut game.state, id).unwrap();
    villager.offers = Some(list);
    villager.trading_player = Some(player_id);
    id
}

/// [`summon_villager`] and opens its merchant screen.
fn open_villager(game: &mut Game, list: MerchantOffers) -> i32 {
    let id = summon_villager(game, list);
    open_merchant_screen(&mut game.state, ALEX, id);
    id
}

#[test]
fn m11e_me_open_sends_screen_offers_and_content() {
    let mut game = Game::new();
    let id = summon_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    {
        let villager = villager_state(&mut game.state, id).unwrap();
        villager.xp = 12;
        villager.data = VillagerData::new(villager.data.villager_type, villager.data.profession, 2);
    }
    open_merchant_screen(&mut game.state, ALEX, id);
    let packets = game.take();
    let screens: Vec<OpenScreen> = decode(&packets, cb::OPEN_SCREEN);
    assert_eq!(screens.len(), 1);
    assert_eq!(
        screens[0].menu_type.0,
        merchant_menu::menu_type_id().unwrap()
    );
    assert_eq!(
        screens[0].title,
        TextComponent::translatable("entity.minecraft.villager.none", Vec::new())
    );
    let sent: Vec<OffersPacket> = decode(&packets, cb::MERCHANT_OFFERS);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].villager_level.0, 2);
    assert_eq!(sent[0].villager_xp.0, 12);
    assert!(sent[0].show_progress);
    assert!(sent[0].can_restock);
    assert_eq!(sent[0].offers.len(), 1);
    assert_eq!(
        sent[0].offers[0].buy_a.item_and_count(),
        Some((
            i32::from(ItemId::from_name("minecraft:emerald").unwrap().raw()),
            2
        ))
    );
    assert!(!sent[0].offers[0].out_of_stock);
    assert_eq!(
        game.state
            .containers
            .merchants
            .get(ALEX)
            .map(|session| session.merchant),
        Some(id)
    );
    // The menu stays valid over a tick (the merchant is alive and nearby).
    game.ticks(1);
    assert!(game.state.containers.merchants.get(ALEX).is_some());
}

#[test]
fn m11e_me_select_trade_moves_the_payment() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    assert!(
        still_valid(&game.state, ALEX),
        "the merchant menu is valid (alive, trading player, in range)"
    );
    assert_eq!(
        game.state
            .containers
            .merchants
            .get(ALEX)
            .map(|session| session.merchant),
        Some(id)
    );
    game.set_item(9, stack("minecraft:emerald", 5));
    assert_eq!(
        game.count("minecraft:emerald"),
        5,
        "the emeralds were put in the inventory"
    );
    game.select(0);
    assert_eq!(
        game.count("minecraft:emerald"),
        0,
        "the payment left the inventory"
    );
    let menu = game.state.players[&ALEX]
        .inventory()
        .menus
        .open_menu()
        .unwrap();
    let local = menu.local.clone();
    assert_eq!(
        local[SLOT_INPUT_1].stack(),
        Some(&stack("minecraft:emerald", 5)),
        "local slots: {local:?}"
    );
    assert_eq!(
        local[SLOT_RESULT].stack(),
        Some(&stack("minecraft:bread", 3)),
        "local slots: {local:?}"
    );
}

#[test]
fn m11e_me_take_rewards_xp_and_counts_the_use() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.set_item(9, stack("minecraft:emerald", 2));
    game.select(0);
    game.take();
    game.click(2);
    let player_id = game.state.players[&ALEX].entity_id();
    let villager = villager_state(&mut game.state, id).unwrap();
    assert_eq!(villager.xp, 2, "the offer's experience was awarded");
    assert_eq!(
        villager
            .offers
            .as_ref()
            .unwrap()
            .offers()
            .next()
            .unwrap()
            .uses,
        1
    );
    assert_eq!(villager.last_traded_player, Some(player_id));
    assert_eq!(game.count("minecraft:emerald"), 0, "the payment was taken");
    assert_eq!(
        game.state.players[&ALEX]
            .inventory()
            .menus
            .open_menu()
            .unwrap()
            .core
            .carried,
        stack("minecraft:bread", 3),
        "the sold bread is on the cursor"
    );
}

#[test]
fn m11e_me_quick_move_repeats_while_the_result_refills() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.set_item(9, stack("minecraft:emerald", 5));
    game.select(0);
    game.quick_click(2);
    let villager = villager_state(&mut game.state, id).unwrap();
    assert_eq!(
        villager
            .offers
            .as_ref()
            .unwrap()
            .offers()
            .next()
            .unwrap()
            .uses,
        2,
        "Paper's QUICK_MOVE loop takes again while the result refills"
    );
    assert_eq!(villager.xp, 4, "both trades awarded experience");
}

#[test]
fn m11e_me_level_up_generates_the_next_tier() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 1),
            ("minecraft:bread", 1),
            12,
            5,
        )]),
    );
    villager_state(&mut game.state, id).unwrap().xp = 9;
    game.set_item(9, stack("minecraft:emerald", 1));
    game.select(0);
    game.take();
    game.click(2);
    let villager = villager_state(&mut game.state, id).unwrap();
    assert_eq!(villager.data.level, 2, "10 xp reaches level 2");
    assert_eq!(villager.xp, 14);
    let packets = game.take();
    assert!(
        !decode::<OffersPacket>(&packets, cb::MERCHANT_OFFERS).is_empty(),
        "the level-up sends the offers again"
    );
}

#[derive(Debug)]
struct CancelTrade;

impl GameHooks for CancelTrade {
    fn player_trade(
        &self,
        _scope: plank_game::hooks::Scope,
        _event: &PlayerTrade,
    ) -> Decision<TradeChange> {
        Decision::Cancel
    }
}

#[test]
fn m11e_me_cancelled_trade_changes_nothing() {
    let mut game = Game::new();
    install_hooks(&mut game.state, Arc::new(CancelTrade));
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.set_item(9, stack("minecraft:emerald", 2));
    game.select(0);
    game.take();
    game.click(2);
    let villager = villager_state(&mut game.state, id).unwrap();
    assert_eq!(villager.xp, 0);
    assert_eq!(
        villager
            .offers
            .as_ref()
            .unwrap()
            .offers()
            .next()
            .unwrap()
            .uses,
        0
    );
    let menu = game.state.players[&ALEX]
        .inventory()
        .menus
        .open_menu()
        .unwrap();
    assert_eq!(
        menu.local[SLOT_INPUT_1].stack(),
        Some(&stack("minecraft:emerald", 2)),
        "the payment stays"
    );
    assert!(
        menu.core.carried.is_empty(),
        "the taken result is discarded"
    );
}

#[test]
fn m11e_me_close_returns_the_payment_and_stops_the_trade() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.set_item(9, stack("minecraft:emerald", 5));
    game.select(0);
    game.take();
    game.close();
    let villager = villager_state(&mut game.state, id).unwrap();
    assert_eq!(villager.trading_player, None);
    assert!(game.state.containers.merchants.get(ALEX).is_none());
    assert_eq!(
        game.count("minecraft:emerald"),
        5,
        "the payment went back into the inventory"
    );
}

#[test]
fn m11e_me_prepare_interaction_generates_the_offers() {
    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let id = game
        .state
        .summon_entity("minecraft:villager", feet, None)
        .unwrap();
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    prepare_interaction(&mut game.state, id, emerald);
    let villager = villager_state(&mut game.state, id).unwrap();
    assert!(
        villager.offers.is_some(),
        "getOffers filled the list (empty without a profession)"
    );
}

/// T4: preparing the interaction of a sleeping villager generates nothing (the source
/// returns before `getOffers`).
#[test]
fn m11e_me_prepare_interaction_skips_a_sleeping_villager() {
    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let id = game
        .state
        .summon_entity("minecraft:villager", feet, None)
        .unwrap();
    {
        let entity = game
            .state
            .block_changes
            .context
            .entities
            .get_mut(id)
            .unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        mob.mob.sleeping_pos = Some(BlockPos::new(0, 64, 0));
    }
    let emerald = ItemId::from_name("minecraft:emerald").unwrap();
    prepare_interaction(&mut game.state, id, emerald);
    let villager = villager_state(&mut game.state, id).unwrap();
    assert!(
        villager.offers.is_none(),
        "no generation for a sleeping villager"
    );
}

#[test]
fn m11e_me_hero_of_the_village_discounts_the_offers() {
    let mut game = Game::new();
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .living_mut()
        .effects
        .add(MobEffectInstance::new(
            effect_id("minecraft:hero_of_the_village"),
            200,
            0,
        ));
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 10),
            ("minecraft:bread", 1),
            4,
            1,
        )]),
    );
    let villager = villager_state(&mut game.state, id).unwrap();
    let special = villager
        .offers
        .as_ref()
        .unwrap()
        .offers()
        .next()
        .unwrap()
        .special_price_diff;
    assert_eq!(special, -3, "floor((0.3 + 0.0625 * 0) * 10)");
    let packets = game.take();
    let sent: Vec<OffersPacket> = decode(&packets, cb::MERCHANT_OFFERS);
    assert_eq!(
        sent[0].offers[0].special_price_diff, -3,
        "the packet carries the discounted price"
    );
}

/// A stored offer with `Paper.IgnoreDiscounts` keeps its price under the hero effect and
/// keeps the key when it is saved; the offer beside it is discounted as usual.
#[test]
fn an_offer_that_ignores_discounts_keeps_its_price_and_its_key() {
    let mut game = Game::new();
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .living_mut()
        .effects
        .add(MobEffectInstance::new(
            effect_id("minecraft:hero_of_the_village"),
            200,
            0,
        ));
    let plain = offer(("minecraft:emerald", 10), ("minecraft:bread", 1), 4, 1);
    let fixed = plain.to_nbt().unwrap().with("Paper.IgnoreDiscounts", true);
    let stored = Compound::new().with(
        "Offers",
        Compound::new().with(
            "Recipes",
            Tag::List(vec![
                Tag::Compound(fixed),
                Tag::Compound(plain.to_nbt().unwrap()),
            ]),
        ),
    );
    let id = open_villager(&mut game, MerchantOffers::from_nbt(&stored).unwrap());
    let villager = villager_state(&mut game.state, id).unwrap();
    let list = villager.offers.as_ref().unwrap();
    let prices: Vec<i32> = list.offers().map(|o| o.special_price_diff).collect();
    assert_eq!(prices, [0, -3]);
    let mut saved = Compound::new();
    list.write(&mut saved);
    let recipes = saved.compound("Offers").unwrap().list("Recipes").unwrap();
    let flags: Vec<Option<bool>> = recipes
        .iter()
        .map(|r| {
            r.as_compound()
                .and_then(|r| r.boolean("Paper.IgnoreDiscounts"))
        })
        .collect();
    assert_eq!(flags, [Some(true), None]);
}

#[test]
fn m11e_me_wandering_trader_screen_has_no_progress_or_restock() {
    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let id = game
        .state
        .summon_entity("minecraft:wandering_trader", feet, None)
        .unwrap();
    let player_id = game.state.players[&ALEX].entity_id();
    {
        let trader = trader_state(&mut game.state, id).unwrap();
        trader.offers = Some(offers(vec![offer(
            ("minecraft:emerald", 1),
            ("minecraft:bread", 2),
            4,
            1,
        )]));
        trader.trading_player = Some(player_id);
    }
    open_merchant_screen(&mut game.state, ALEX, id);
    let packets = game.take();
    let screens: Vec<OpenScreen> = decode(&packets, cb::OPEN_SCREEN);
    assert_eq!(
        screens[0].title,
        TextComponent::translatable("entity.minecraft.wandering_trader", Vec::new())
    );
    let sent: Vec<OffersPacket> = decode(&packets, cb::MERCHANT_OFFERS);
    assert_eq!(sent[0].villager_level.0, 1);
    assert_eq!(sent[0].villager_xp.0, 0);
    assert!(!sent[0].show_progress);
    assert!(!sent[0].can_restock);
}

#[test]
fn m11e_me_quick_move_result_trades_and_gives_the_stack() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.set_item(9, stack("minecraft:emerald", 2));
    game.select(0);
    game.take();
    game.quick_click(2);
    let villager = villager_state(&mut game.state, id).unwrap();
    assert_eq!(
        villager
            .offers
            .as_ref()
            .unwrap()
            .offers()
            .next()
            .unwrap()
            .uses,
        1
    );
    assert_eq!(
        game.count("minecraft:bread"),
        3,
        "the sold bread is in the inventory"
    );
    assert_eq!(game.count("minecraft:emerald"), 0, "the payment was taken");
}

#[derive(Debug)]
struct CancelSelect;

impl GameHooks for CancelSelect {
    fn trade_select(&self, _scope: plank_game::hooks::Scope, _event: &TradeSelect) -> Decision {
        Decision::Cancel
    }
}

#[test]
fn m11e_me_cancelled_selection_keeps_the_inventory() {
    let mut game = Game::new();
    install_hooks(&mut game.state, Arc::new(CancelSelect));
    open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.set_item(9, stack("minecraft:emerald", 5));
    game.select(0);
    let menu = game.state.players[&ALEX]
        .inventory()
        .menus
        .open_menu()
        .unwrap();
    assert!(menu.local[SLOT_INPUT_1].is_empty(), "nothing moved");
    assert_eq!(game.count("minecraft:emerald"), 5);
}

#[derive(Debug)]
struct CheapTrade;

impl GameHooks for CheapTrade {
    fn player_trade(
        &self,
        _scope: plank_game::hooks::Scope,
        event: &PlayerTrade,
    ) -> Decision<TradeChange> {
        let mut offer = event.offer.clone();
        offer.base_cost_a = ItemCost::simple(ItemId::from_name("minecraft:emerald").unwrap(), 1);
        Decision::Modify(TradeChange {
            offer: Some(offer),
            increase_trade_uses: false,
            reward_exp: false,
        })
    }
}

#[test]
fn m11e_me_modified_trade_uses_the_replacement_and_the_flags() {
    let mut game = Game::new();
    install_hooks(&mut game.state, Arc::new(CheapTrade));
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.set_item(9, stack("minecraft:emerald", 2));
    game.select(0);
    game.take();
    game.click(2);
    let villager = villager_state(&mut game.state, id).unwrap();
    assert_eq!(villager.xp, 0, "rewarding experience was refused");
    assert_eq!(
        villager
            .offers
            .as_ref()
            .unwrap()
            .offers()
            .next()
            .unwrap()
            .uses,
        0,
        "the use was not counted"
    );
    assert_eq!(
        game.state.players[&ALEX]
            .inventory()
            .menus
            .open_menu()
            .unwrap()
            .local[SLOT_INPUT_1]
            .stack(),
        Some(&stack("minecraft:emerald", 1)),
        "the replacement took one emerald, the rest stays in the payment slot"
    );
}

/// T3: a brain-side restock (the entity's offers change while the menu is open) reaches
/// the menu and the client as an offers packet, and the next trade counts its use on the
/// restocked offer instead of copying the stale menu list back over the restock.
#[test]
fn m11e_me_restock_reaches_the_open_menu_and_is_not_undone_by_a_trade() {
    let mut game = Game::new();
    let mut list = offers(vec![offer(
        ("minecraft:emerald", 2),
        ("minecraft:bread", 3),
        4,
        2,
    )]);
    list.offers_mut().next().unwrap().uses = 4; // sold out
    let id = open_villager(&mut game, list);
    game.take();
    // The brain restocks: uses back, demand updated (as `Villager.restock` leaves it).
    {
        let villager = villager_state(&mut game.state, id).unwrap();
        let offer = villager
            .offers
            .as_mut()
            .unwrap()
            .offers_mut()
            .next()
            .unwrap();
        offer.uses = 0;
        offer.demand = 4;
    }
    game.ticks(1);
    let packets = game.take();
    let sent: Vec<OffersPacket> = decode(&packets, cb::MERCHANT_OFFERS);
    assert!(
        sent.iter().any(|packet| {
            packet
                .offers
                .first()
                .is_some_and(|offer| offer.uses == 0 && offer.demand == 4)
        }),
        "the restock reached the client: {sent:?}"
    );
    {
        let menu = game
            .state
            .players
            .get_mut(&ALEX)
            .unwrap()
            .inventory_mut()
            .menus
            .open_menu_mut()
            .unwrap();
        let merchant = menu.logic.as_merchant().unwrap();
        assert_eq!(
            merchant.offers().offers().next().unwrap().uses,
            0,
            "the menu sees the restocked offer"
        );
    }
    // Trading now counts the use on the restocked list; the restock's demand survives.
    game.set_item(9, stack("minecraft:emerald", 2));
    game.select(0);
    game.take();
    game.click(2);
    let villager = villager_state(&mut game.state, id).unwrap();
    let offer = villager.offers.as_ref().unwrap().offers().next().unwrap();
    assert_eq!(offer.uses, 1, "the trade counted on the restocked offer");
    assert_eq!(
        offer.demand, 4,
        "syncing the trade back did not undo the restock"
    );
    assert_eq!(villager.xp, 2, "the restocked offer could be traded");
}

/// T3: the TRADE reputation gossip from a completed trade refreshes the trading player's
/// special prices during the same session (reputation 9 -> 11 at multiplier 0.2 crosses
/// the floor from -1 to -2) and the client gets the new offers packet.
#[test]
fn m11e_me_trade_reputation_refreshes_prices_in_the_open_menu() {
    let mut game = Game::new();
    let list = offers(vec![{
        let mut offer = offer(("minecraft:emerald", 2), ("minecraft:bread", 3), 12, 1);
        offer.price_multiplier = 0.2;
        offer
    }]);
    let id = summon_villager(&mut game, list);
    {
        let uuid = game.state.players[&ALEX].uuid().as_u128();
        let villager = villager_state(&mut game.state, id).unwrap();
        villager.gossips.add(
            uuid,
            plank_game::village::gossip::GossipType::MinorPositive,
            9,
        );
    }
    open_merchant_screen(&mut game.state, ALEX, id);
    game.take(); // the open's packet carries special -1 at reputation 9
    game.set_item(9, stack("minecraft:emerald", 2));
    game.select(0);
    game.take();
    game.click(2);
    game.ticks(2);
    let packets = game.take();
    let sent: Vec<OffersPacket> = decode(&packets, cb::MERCHANT_OFFERS);
    assert!(
        sent.iter().any(|packet| {
            packet
                .offers
                .first()
                .is_some_and(|offer| offer.special_price_diff == -2)
        }),
        "the TRADE gossip refreshed the prices for the client: {sent:?}"
    );
    let villager = villager_state(&mut game.state, id).unwrap();
    assert_eq!(
        villager
            .offers
            .as_ref()
            .unwrap()
            .offers()
            .next()
            .unwrap()
            .special_price_diff,
        -2,
        "floor(11 * 0.2) on the villager too"
    );
}

/// A game where the player trades with a witness villager with one 0.2-multiplier offer,
/// next to a victim villager the witness can see: `(game, witness, victim)`.
fn witnessed_kill_setup() -> (Game, i32, i32) {
    let mut game = Game::new();
    let list = offers(vec![{
        let mut offer = offer(("minecraft:emerald", 2), ("minecraft:bread", 3), 12, 1);
        offer.price_multiplier = 0.2;
        offer
    }]);
    let witness = open_villager(&mut game, list);
    game.take();
    let feet = game.state.players[&ALEX].pos();
    let victim = game
        .state
        .summon_entity(
            "minecraft:villager",
            Vec3::new(feet.x + 3.0, feet.y, feet.z),
            None,
        )
        .unwrap();
    // A few ticks let the victim settle; then its nearest-visible memory names the
    // witness, which is what the death's tellWitnessesThatIWasMurdered reads (the sensing
    // itself is tested elsewhere; this pins the death-to-packet path).
    game.ticks(3);
    game.take();
    let entity = game
        .state
        .block_changes
        .context
        .entities
        .get_mut(victim)
        .unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("a villager");
    };
    let brain = mob.ai.as_mut().unwrap().brain.as_deref_mut().unwrap();
    brain.memories.set(
        plank_game::entity::ai::brain::memory::MemoryId::NearestVisibleLivingEntities,
        plank_game::entity::ai::brain::memory::MemoryValue::Visible(
            plank_game::entity::ai::brain::memory::NearestVisible::new(vec![
                plank_game::entity::EntityRef::Stored(witness),
            ]),
        ),
    );
    (game, witness, victim)
}

/// A kill source of the player's melee attack.
fn player_kill(game: &Game) -> plank_game::living::damage::DamageSource {
    let player = plank_game::entity::EntityRef::Player(game.state.players[&ALEX].entity_id());
    let mut source = plank_game::living::damage::DamageSource::of("minecraft:player_attack");
    source.direct = Some(player);
    source.causing = Some(player);
    source
}

/// A witnessed kill refreshes the trading witness's prices inside the death handling:
/// the offers packet carries the new special price and goes out before the victim's
/// death event, in the death's own tick (not at the witness's next AI step).
#[test]
fn m11e_me_witnessed_kill_resends_the_offers_before_the_death_packets() {
    use plank_game::entity::events::EntityEvent;

    let (mut game, witness, victim) = witnessed_kill_setup();
    let player_id = game.state.players[&ALEX].entity_id();
    assert_eq!(
        villager_state(&mut game.state, witness)
            .unwrap()
            .trading_player,
        Some(player_id),
        "the witness still trades with the player"
    );
    let source = player_kill(&game);
    let outcome = plank_game::entity::mob::living::hurt_stored(
        &mut game.state.level_blocks(),
        victim,
        &source,
        1000.0,
    );
    assert!(outcome.died, "the victim died");
    let queued = game.state.block_changes.context.events.entities.events();
    assert!(
        queued.iter().any(|event| matches!(
            event,
            EntityEvent::MerchantPrices { merchant, player }
                if *merchant == witness && *player == player_id
        )),
        "the death queued the witness's price refresh: {queued:?}"
    );
    game.state.drain_entity_events();
    let packets = game.take();
    let sent: Vec<OffersPacket> = decode(&packets, cb::MERCHANT_OFFERS);
    assert!(
        sent.iter().any(|packet| packet
            .offers
            .first()
            .is_some_and(|offer| offer.special_price_diff == 25)),
        "the witnessed kill (reputation -125 at multiplier 0.2) resent the prices: {sent:?}"
    );
    let offers_at = packets
        .iter()
        .position(|(id, _)| *id == cb::MERCHANT_OFFERS)
        .expect("an offers packet in the death's tick");
    let death_at = packets
        .iter()
        .position(|(id, body)| {
            if *id != cb::ENTITY_EVENT {
                return false;
            }
            let mut bytes: &[u8] = body;
            EntityEventPacket::decode(&mut bytes)
                .is_ok_and(|event| event.entity_id == victim && event.event == 3)
        })
        .expect("the victim's death event");
    assert!(
        offers_at < death_at,
        "the offers go out in the death handling, before its event (offers {offers_at}, death {death_at})"
    );
    assert_eq!(
        villager_state(&mut game.state, witness)
            .unwrap()
            .offers
            .as_ref()
            .unwrap()
            .offers()
            .next()
            .unwrap()
            .special_price_diff,
        25,
        "floor(-125 * 0.2) on the villager too"
    );
}

/// The registry ids of the sound packets in `packets`.
fn sound_ids(packets: &[(i32, Bytes)]) -> Vec<i32> {
    decode::<plank_protocol::packets::play::Sound>(packets, cb::SOUND)
        .iter()
        .filter_map(|sound| match sound.sound {
            plank_protocol::packets::play::SoundEventRef::Registry(id) => Some(id),
            plank_protocol::packets::play::SoundEventRef::Direct { .. } => None,
        })
        .collect()
}

/// The villager's `ambientSoundTime`.
fn ambient_time(game: &Game, id: i32) -> i32 {
    let entity = game.state.block_changes.context.entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob");
    };
    mob.mob.body.ambient_sound_time
}

/// The registry id of a sound event name.
fn sound_id(name: &str) -> i32 {
    i32::try_from(plank_game::entity::mob::sounds::sound_id(name).unwrap()).unwrap()
}

/// T5: placing matching payment plays the trade-updated yes once (and resets the ambient
/// timer); the take that follows is silent because `notifyTrade` reset the timer, and
/// the timer stays reset afterwards.
#[test]
fn m11e_me_trade_sounds_follow_the_ambient_timer() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.take();
    game.set_item(9, stack("minecraft:emerald", 2));
    game.select(0);
    let yes = sound_id("minecraft:entity.villager.yes");
    assert_eq!(
        sound_ids(&game.take()),
        vec![yes],
        "placing matching payment plays yes once"
    );
    // A villager is no `Animal`: its interval is the Mob default 80.
    assert_eq!(
        ambient_time(&game, id),
        -80,
        "the placement reset the ambient timer"
    );
    game.click(2);
    let after_take = sound_ids(&game.take());
    assert!(
        !after_take.contains(&yes),
        "the trade itself is silent (notifyTrade reset the timer): {after_take:?}"
    );
    assert_eq!(ambient_time(&game, id), -80);
}

/// T5: a second placement inside the 20-tick window after a reset stays silent.
#[test]
fn m11e_me_repeated_placement_within_twenty_ticks_stays_silent() {
    let mut game = Game::new();
    open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.take();
    game.set_item(9, stack("minecraft:emerald", 5));
    // Menu slot 3 is inventory slot 9; slot 0 is the first payment slot.
    game.click(3);
    game.click(0);
    let yes = sound_id("minecraft:entity.villager.yes");
    assert_eq!(
        sound_ids(&game.take()),
        vec![yes],
        "the first placement sounds"
    );
    game.click(0); // pick the payment back up
    game.click(3); // put it in the inventory
    game.take();
    game.click(3);
    game.click(0);
    assert!(
        sound_ids(&game.take()).is_empty(),
        "the second placement inside the window is silent"
    );
}

/// T5: a quick move sends no sound (`playTradeSound` is `Level.playLocalSound`, which does
/// nothing on a server), the trade-updated sound stays silent, and the ambient timer ends
/// reset.
#[test]
fn m11e_me_quick_move_sends_no_sound_and_resets_the_timer() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            12,
            1,
        )]),
    );
    game.take();
    game.set_item(9, stack("minecraft:emerald", 4));
    game.select(0);
    let yes = sound_id("minecraft:entity.villager.yes");
    assert_eq!(sound_ids(&game.take()), vec![yes], "the placement's yes");
    game.quick_click(2);
    assert_eq!(sound_ids(&game.take()), Vec::<i32>::new(), "both takes");
    assert_eq!(
        ambient_time(&game, id),
        -80,
        "each take reset the ambient timer"
    );
}

/// The (registry id, pitch) of every sound packet in `packets`.
fn sound_pitches(packets: &[(i32, Bytes)]) -> Vec<(i32, f32)> {
    decode::<plank_protocol::packets::play::Sound>(packets, cb::SOUND)
        .iter()
        .filter_map(|sound| match sound.sound {
            plank_protocol::packets::play::SoundEventRef::Registry(id) => Some((id, sound.pitch)),
            plank_protocol::packets::play::SoundEventRef::Direct { .. } => None,
        })
        .collect()
}

/// Leftover 1: the trade-updated sound draws the voice pitch from the entity random at
/// the official point (inside the gated `notifyTradeUpdated`), advancing it by exactly
/// the two pitch floats — the placement's yes carries that pitch, not 1.0.
#[test]
fn m11e_me_trade_updated_sound_draws_the_voice_pitch() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.take();
    let mut reference = game.state.block_changes.context.entity_random.clone();
    let expected = plank_game::entity::mob::living::voice_pitch(&mut reference, false);
    game.set_item(9, stack("minecraft:emerald", 2));
    game.select(0);
    let yes = sound_id("minecraft:entity.villager.yes");
    assert_eq!(
        sound_pitches(&game.take()),
        vec![(yes, expected)],
        "the placement's yes carries the drawn voice pitch"
    );
    let mut actual = game.state.block_changes.context.entity_random.clone();
    assert_eq!(
        actual.next_int(1000),
        reference.next_int(1000),
        "exactly the two pitch floats were drawn"
    );
    let _ = ambient_time(&game, id);
}

#[test]
fn m11e_me_disconnect_returns_the_payment_and_stops_the_trade() {
    let mut game = Game::new();
    let id = open_villager(
        &mut game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]),
    );
    game.set_item(9, stack("minecraft:emerald", 5));
    game.select(0);
    game.take();
    game.state
        .handle(Inbound::Leave { connection: ALEX }, Instant::now());
    let villager = villager_state(&mut game.state, id).unwrap();
    assert_eq!(villager.trading_player, None);
    assert!(game.state.containers.merchants.get(ALEX).is_none());
    // The payment could not go back into the leaving player's inventory: it was dropped
    // (queued as a world event, or already an item entity).
    let queued = game
        .state
        .block_changes
        .context
        .events
        .drain()
        .any(|event| matches!(event, plank_game::world::events::WorldEvent::SpawnItem { stack, .. } if stack.item() == ItemId::from_name("minecraft:emerald").unwrap()));
    let area = [-40.0, -80.0, -40.0, 40.0, 40.0, 40.0];
    let spawned = game
        .state
        .block_changes
        .context
        .entities
        .entities_in(&area, |_| true)
        .into_iter()
        .any(|id| {
            matches!(
                game.state
                    .block_changes
                    .context
                    .entities
                    .get(id)
                    .map(|entity| &entity.kind),
                Some(plank_game::entity::EntityKind::Item(item))
                    if item.stack().item() == ItemId::from_name("minecraft:emerald").unwrap()
            )
        });
    assert!(queued || spawned, "the payment was dropped into the world");
}

/// A villager selling 3 bread for 2 emeralds, `uses` times, with `emeralds` chosen.
fn bread_stall(game: &mut Game, emeralds: i32, uses: i32) -> i32 {
    let id = open_villager(
        game,
        offers(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            uses,
            2,
        )]),
    );
    game.set_item(9, stack("minecraft:emerald", emeralds));
    game.select(0);
    game.take();
    id
}

fn bread_crafted(game: &Game) -> i32 {
    game.state.players[&ALEX]
        .stats()
        .get(&plank_game::stat::StatKey::new(
            plank_game::stat::StatKind::Crafted,
            "minecraft:bread",
        ))
}

fn click_button(game: &mut Game, button: i8, input: play::inventory::ClickType) {
    let packet = ContainerClick {
        container_id: VarInt(game.open_id()),
        state_id: VarInt(game.state_id()),
        slot: 2,
        button,
        input,
        changed_slots: Vec::new(),
        carried: HashedStack::EMPTY,
    };
    game.packet(play::Serverbound::ContainerClick(packet));
}

fn bread_on_the_ground(game: &Game) -> (usize, i32) {
    let counts: Vec<i32> = game
        .state
        .block_changes
        .context
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            plank_game::entity::EntityKind::Item(item)
                if item.stack().item().name() == "minecraft:bread" =>
            {
                Some(item.stack().count())
            }
            _ => None,
        })
        .collect();
    (counts.len(), counts.iter().sum())
}

/// `MerchantResultSlot` counts `minecraft:crafted` by what a removal asked for or a quick
/// move moved; a number key counts nothing (`onSwapCraft` is not overridden).
#[test]
fn a_trade_counts_the_crafted_statistic_as_the_result_slot_does() {
    use play::inventory::ClickType;

    for (label, button, input, crafted) in [
        ("left click", 0, ClickType::Pickup, 3),
        ("right click", 1, ClickType::Pickup, 2),
        ("drop key", 0, ClickType::Throw, 1),
        ("number key", 0, ClickType::Swap, 0),
    ] {
        let mut game = Game::new();
        bread_stall(&mut game, 2, 4);
        click_button(&mut game, button, input);
        assert_eq!(game.count("minecraft:emerald"), 0, "{label}: traded");
        assert_eq!(bread_crafted(&game), crafted, "{label}");
    }
    let mut game = Game::new();
    bread_stall(&mut game, 4, 4);
    game.quick_click(2);
    assert_eq!(bread_crafted(&game), 6);
}

/// Ctrl+Q takes again while the result refills: until the payment or the stock runs out.
#[test]
fn throwing_the_whole_result_trades_while_it_refills() {
    use play::inventory::ClickType;

    for (label, emeralds, uses, trades) in [("payment", 7, 9, 3), ("stock", 10, 2, 2)] {
        let mut game = Game::new();
        let id = bread_stall(&mut game, emeralds, uses);
        click_button(&mut game, 1, ClickType::Throw);
        assert_eq!(
            bread_on_the_ground(&game),
            (usize::try_from(trades).unwrap(), 3 * trades),
            "{label}"
        );
        assert_eq!(bread_crafted(&game), 3 * trades, "{label}");
        let villager = villager_state(&mut game.state, id).unwrap();
        let offer = villager.offers.as_ref().unwrap().offers().next().unwrap();
        assert_eq!(offer.uses, trades, "{label}");
        game.close();
        assert_eq!(
            game.count("minecraft:emerald"),
            emeralds - 2 * trades,
            "{label}"
        );
    }
}

/// The clicks that take a trade result: label, button, input.
const RESULT_TAKES: [(&str, i8, play::inventory::ClickType); 7] = {
    use play::inventory::ClickType;
    [
        ("left click", 0, ClickType::Pickup),
        ("right click", 1, ClickType::Pickup),
        ("shift click", 0, ClickType::QuickMove),
        ("number key", 0, ClickType::Swap),
        ("off-hand key", 40, ClickType::Swap),
        ("drop key", 0, ClickType::Throw),
        ("ctrl drop key", 1, ClickType::Throw),
    ]
};

const BOTH_VERSIONS: [plank_data::GameVersion; 2] = [
    plank_data::GameVersion::V26_3,
    plank_data::GameVersion::V26_4,
];

/// Everything of `item` the player has or threw: inventory (off hand included), cursor and
/// ground.
fn everywhere(game: &Game, item: &str) -> i32 {
    let player = &game.state.players[&ALEX];
    let items = &player.inventory().items;
    let held: i32 = (0..plank_game::inventory::player::CONTAINER_SIZE)
        .filter_map(|slot| items.stack(slot))
        .filter(|stack| stack.item().name() == item)
        .map(|stack| stack.count())
        .sum();
    let carried = player
        .inventory()
        .menus
        .open_menu()
        .map(|menu| &menu.core.carried)
        .filter(|stack| !stack.is_empty() && stack.item().name() == item)
        .map_or(0, ItemStack::count);
    let ground: i32 = game
        .state
        .block_changes
        .context
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            plank_game::entity::EntityKind::Item(dropped)
                if dropped.stack().item().name() == item =>
            {
                Some(dropped.stack().count())
            }
            _ => None,
        })
        .sum();
    held + carried + ground
}

fn payment(game: &Game) -> i32 {
    game.state.players[&ALEX]
        .inventory()
        .menus
        .open_menu()
        .unwrap()
        .local[SLOT_INPUT_1]
        .stack()
        .map_or(0, ItemStack::count)
}

fn uses(game: &mut Game, villager: i32) -> i32 {
    let villager = villager_state(&mut game.state, villager).unwrap();
    villager
        .offers
        .as_ref()
        .unwrap()
        .offers()
        .next()
        .unwrap()
        .uses
}

/// Paper's refused trade zeroes the taken stack wherever the click put it: no result and no
/// payment, whichever way it was taken.
#[test]
fn a_refused_trade_hands_out_and_takes_nothing() {
    for version in BOTH_VERSIONS {
        plank_data::game_data::with_version(version, || {
            for (label, button, input) in RESULT_TAKES {
                let mut game = Game::new();
                install_hooks(&mut game.state, Arc::new(CancelTrade));
                let id = bread_stall(&mut game, 6, 4);
                click_button(&mut game, button, input);
                let case = format!("{version} {label}");
                assert_eq!(everywhere(&game, "minecraft:bread"), 0, "{case}");
                assert_eq!(payment(&game), 6, "{case}");
                assert_eq!(uses(&mut game, id), 0, "{case}");
                assert_eq!(bread_crafted(&game), 0, "{case}");
                assert_eq!(
                    result_slot(&game),
                    stack("minecraft:bread", 3),
                    "{case}: the slot fills again"
                );
            }
        });
    }
}

/// The result a second take would add to the cursor, and a shift click made while holding
/// something else: the cursor keeps what it held.
#[test]
fn a_refused_trade_leaves_the_cursor_as_it_was() {
    use play::inventory::ClickType;

    for (label, held, input) in [
        ("onto the same item", "minecraft:bread", ClickType::Pickup),
        (
            "shift click while holding",
            "minecraft:dirt",
            ClickType::QuickMove,
        ),
    ] {
        let mut game = Game::new();
        install_hooks(&mut game.state, Arc::new(CancelTrade));
        bread_stall(&mut game, 6, 4);
        game.set_item(10, stack(held, 3));
        // Inventory slot 10 is menu slot 4.
        game.click(4);
        game.click_with(2, input);
        assert_eq!(everywhere(&game, held), 3, "{label}");
        assert_eq!(payment(&game), 6, "{label}");
        assert_eq!(
            everywhere(&game, "minecraft:bread"),
            if held == "minecraft:bread" { 3 } else { 0 },
            "{label}"
        );
    }
}

fn result_slot(game: &Game) -> ItemStack {
    game.state.players[&ALEX]
        .inventory()
        .menus
        .open_menu()
        .unwrap()
        .local[SLOT_RESULT]
        .stack()
        .cloned()
        .unwrap_or_default()
}

/// A trade hook that replaces the offer: one emerald for five apples.
#[derive(Debug)]
struct SwapOffer;

impl GameHooks for SwapOffer {
    fn player_trade(
        &self,
        _scope: plank_game::hooks::Scope,
        _event: &PlayerTrade,
    ) -> Decision<TradeChange> {
        Decision::Modify(TradeChange {
            offer: Some(offer(
                ("minecraft:emerald", 1),
                ("minecraft:apple", 5),
                9,
                1,
            )),
            increase_trade_uses: true,
            reward_exp: true,
        })
    }
}

/// The replacement decides the payment; the stack the slot showed is what the player gets,
/// what the statistic counts and what the repeating clicks look for.
#[test]
fn a_replaced_offer_pays_its_cost_for_the_stack_in_the_slot() {
    // Six emeralds. One per trade now, and the villager's own offer (two) refills the slot
    // while at least two are left: five takes for the repeating clicks.
    let expected = [
        ("left click", 1, 3),
        ("right click", 1, 2),
        ("shift click", 5, 15),
        ("number key", 1, 0),
        ("off-hand key", 1, 0),
        ("drop key", 1, 1),
        ("ctrl drop key", 5, 15),
    ];
    for version in BOTH_VERSIONS {
        plank_data::game_data::with_version(version, || {
            for ((label, button, input), (_, trades, counted)) in
                RESULT_TAKES.into_iter().zip(expected)
            {
                let mut game = Game::new();
                install_hooks(&mut game.state, Arc::new(SwapOffer));
                bread_stall(&mut game, 6, 9);
                click_button(&mut game, button, input);
                let case = format!("{version} {label}");
                assert_eq!(payment(&game), 6 - trades, "{case}");
                assert_eq!(everywhere(&game, "minecraft:bread"), 3 * trades, "{case}");
                assert_eq!(everywhere(&game, "minecraft:apple"), 0, "{case}");
                assert_eq!(bread_crafted(&game), counted, "{case}");
            }
        });
    }
}

/// A hook that refuses every drop of the player.
#[derive(Debug)]
struct KeepDrops;

impl GameHooks for KeepDrops {
    fn drop_item(
        &self,
        _scope: plank_game::hooks::Scope,
        _event: &plank_game::hooks::DropItem,
    ) -> Decision {
        Decision::Cancel
    }
}

/// The first drop of a Ctrl+Q is not looked at; a refused drop inside the loop ends it, after
/// its trade.
#[test]
fn a_refused_drop_ends_the_repeating_throw_as_paper_does() {
    use play::inventory::ClickType;

    for (label, button, trades) in [("drop key", 0, 1), ("ctrl drop key", 1, 2)] {
        let mut game = Game::new();
        install_hooks(&mut game.state, Arc::new(KeepDrops));
        let id = bread_stall(&mut game, 20, 9);
        click_button(&mut game, button, ClickType::Throw);
        assert_eq!(uses(&mut game, id), trades, "{label}");
        assert_eq!(payment(&game), 20 - 2 * trades, "{label}");
        assert_eq!(bread_on_the_ground(&game), (0, 0), "{label}");
        assert_eq!(everywhere(&game, "minecraft:bread"), 3 * trades, "{label}");
    }
}

/// A trade hook that replaces the offer: `0` emeralds for five apples.
#[derive(Debug)]
struct PriceOffer(i32);

impl GameHooks for PriceOffer {
    fn player_trade(
        &self,
        _scope: plank_game::hooks::Scope,
        _event: &PlayerTrade,
    ) -> Decision<TradeChange> {
        Decision::Modify(TradeChange {
            offer: Some(offer(
                ("minecraft:emerald", self.0),
                ("minecraft:apple", 5),
                9,
                1,
            )),
            increase_trade_uses: true,
            reward_exp: true,
        })
    }
}

/// A dearer replacement that the payment covers: its cost leaves, for the stack in the slot.
#[test]
fn a_dearer_replaced_offer_pays_its_cost() {
    // Seven emeralds, three per trade: the repeating clicks trade twice, then the villager's
    // own offer (two) no longer fills the slot.
    let expected = [
        ("left click", 1, 3),
        ("right click", 1, 2),
        ("shift click", 2, 6),
        ("number key", 1, 0),
        ("off-hand key", 1, 0),
        ("drop key", 1, 1),
        ("ctrl drop key", 2, 6),
    ];
    for version in BOTH_VERSIONS {
        plank_data::game_data::with_version(version, || {
            for ((label, button, input), (_, trades, counted)) in
                RESULT_TAKES.into_iter().zip(expected)
            {
                let mut game = Game::new();
                install_hooks(&mut game.state, Arc::new(PriceOffer(3)));
                bread_stall(&mut game, 7, 9);
                click_button(&mut game, button, input);
                let case = format!("{version} {label}");
                assert_eq!(payment(&game), 7 - 3 * trades, "{case}");
                assert_eq!(everywhere(&game, "minecraft:bread"), 3 * trades, "{case}");
                assert_eq!(everywhere(&game, "minecraft:apple"), 0, "{case}");
                assert_eq!(bread_crafted(&game), counted, "{case}");
            }
        });
    }
}

/// A replacement the payment cannot cover trades nothing here (Paper gives the result; see
/// the known differences).
#[test]
fn a_replaced_offer_the_payment_cannot_cover_trades_nothing() {
    for version in BOTH_VERSIONS {
        plank_data::game_data::with_version(version, || {
            for (label, button, input) in RESULT_TAKES {
                let mut game = Game::new();
                install_hooks(&mut game.state, Arc::new(PriceOffer(10)));
                let id = bread_stall(&mut game, 7, 9);
                click_button(&mut game, button, input);
                let case = format!("{version} {label}");
                assert_eq!(payment(&game), 7, "{case}");
                assert_eq!(everywhere(&game, "minecraft:bread"), 0, "{case}");
                assert_eq!(everywhere(&game, "minecraft:apple"), 0, "{case}");
                assert_eq!(uses(&mut game, id), 0, "{case}");
                assert_eq!(bread_crafted(&game), 0, "{case}");
                assert_eq!(result_slot(&game), stack("minecraft:bread", 3), "{case}");
            }
        });
    }
}

/// The villager loses its offers while its screen is open with a payment laid out, as when it
/// loses its job: no click gets the result, before or after the menu heard of it, and the
/// payment comes back.
#[test]
fn a_merchant_without_offers_hands_out_no_result() {
    for version in BOTH_VERSIONS {
        plank_data::game_data::with_version(version, || {
            for ticks in [0, 1, 5] {
                for (label, button, input) in RESULT_TAKES {
                    let mut game = Game::new();
                    let id = bread_stall(&mut game, 2, 4);
                    villager_state(&mut game.state, id).unwrap().offers = None;
                    game.ticks(ticks);
                    let case = format!("{version} {label} after {ticks} ticks");
                    let open = game.state.players[&ALEX].inventory().menus.open_menu();
                    if open.is_none() {
                        // A villager without offers ends the trade in its own tick.
                        assert!(ticks > 0, "{case}");
                        assert_eq!(game.count("minecraft:emerald"), 2, "{case}");
                        assert_eq!(everywhere(&game, "minecraft:bread"), 0, "{case}");
                        continue;
                    }
                    click_button(&mut game, button, input);
                    assert_eq!(everywhere(&game, "minecraft:bread"), 0, "{case}");
                    assert_eq!(payment(&game), 2, "{case}");
                    assert_eq!(bread_crafted(&game), 0, "{case}");
                    game.close();
                    assert_eq!(game.count("minecraft:emerald"), 2, "{case}");
                    assert_eq!(everywhere(&game, "minecraft:bread"), 0, "{case}");
                }
            }
        });
    }
}

/// A merchant screen works only with its merchant: without the session no click gets anything.
#[test]
fn a_merchant_screen_without_its_session_does_nothing() {
    for (label, button, input) in RESULT_TAKES {
        let mut game = Game::new();
        let id = bread_stall(&mut game, 6, 4);
        game.state.containers.merchants.remove(ALEX);
        click_button(&mut game, button, input);
        assert_eq!(everywhere(&game, "minecraft:bread"), 0, "{label}");
        assert_eq!(payment(&game), 6, "{label}");
        assert_eq!(uses(&mut game, id), 0, "{label}");
    }
}
