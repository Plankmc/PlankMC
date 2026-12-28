//! The merchant menu on the application side (M11e ME): the open session per player, the
//! offers packet, the trade selection, the result trades and the Paper trade events.
//!
//! A session is one player trading with one villager or wandering trader. Opening it
//! ([`open_merchant_screen`], after the entity interaction started the trade) lazily generates
//! the merchant's offers, applies the villager's special prices (gossip reputation and hero of
//! the village), opens the menu and sends `open_screen`, the menu content and the
//! `merchant_offers` packet. [`select_trade`] handles the serverbound selection (Paper's
//! `TradeSelectEvent`, then the hint and the payment slots). Taking the result records a
//! pending trade in the menu; [`process_pending_trade`] fires Paper's `PlayerTradeEvent` and
//! then completes it (payment, uses, experience, level-up, new offers) or cancels it.
//! [`menu_removed`], [`menu_closed`], [`tick`] and [`player_left`] keep the session and the
//! merchant's trading player in step with the menu.
//!
//! Known differences: the `ignoreDiscounts` offer field is not saved, so discounts always
//! apply; the effect event of the level-up regeneration is not hooked.

use std::collections::BTreeMap;
use std::sync::Arc;

use plank_game::entity::EntityKind;
use plank_game::entity::events::EntityEvent;
use plank_game::entity::mob::kinds::villager::VillagerState;
use plank_game::entity::mob::kinds::wandering_trader::TraderState;
use plank_game::entity::mob::sounds::sound_id;
use plank_game::entity::mob::species::Species;
use plank_game::entity::orb;
use plank_game::hooks::ItemRef;
use plank_game::hooks::{PlayerRef, PlayerTrade, TradeChange, TradeSelect};
use plank_game::interaction::rules::{STANDING_EYE_HEIGHT, distance_to_box_squared};
use plank_game::inventory::player::{CONTAINER_SIZE, ItemDrop};
use plank_game::living::effects::{MobEffectInstance, effect_id};
use plank_game::menu::MenuOutput;
use plank_game::menu::merchant::{
    self as merchant_menu, CompletedTrade, MerchantData, PendingTrade,
};
use plank_game::village::offers::{ItemCost, MerchantOffers, Offer};
use plank_game::village::trade_tables::{
    MerchantInfo, add_offers_from_trade_set, trade_data, trade_set_random,
};
use plank_game::world::events::SoundSource;
use plank_items::ItemStack;
use plank_items::wire::{Wire, Writer};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{
    MerchantOffer, MerchantOffers as MerchantOffersPacket, OpenScreen,
};
use plank_protocol::types::{EncodedItemCost, VarInt};
use plank_types::{TextComponent, Vec3};

use super::super::ServerState;
use super::super::containers::{close_previous_menu, with_menus};
use super::super::inventory::{
    InventoryState, deliver_now, deliver_to, encode_stack, player_state,
};
use super::super::player::Player;

/// The clientbound offers packet id (`minecraft:merchant_offers`).
pub(crate) const MERCHANT_OFFERS_PACKET: i32 =
    plank_protocol::ids::play::clientbound::MERCHANT_OFFERS;
/// The serverbound trade selection packet id (`minecraft:select_trade`).
pub(crate) const SELECT_TRADE_PACKET: i32 = plank_protocol::ids::play::serverbound::SELECT_TRADE;

/// `AbstractVillager` interaction padding: `isWithinEntityInteractionRange(this, 4.0)`.
const MERCHANT_INTERACTION_PADDING: f64 = 4.0;
/// The villager type registry the trade predicates read.
const VILLAGER_TYPE: &str = "minecraft:villager_type";
/// The villager profession registry.
const VILLAGER_PROFESSION: &str = "minecraft:villager_profession";

/// One open merchant menu: the merchant entity and the menu's window id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MerchantSession {
    /// The merchant entity id.
    pub(crate) merchant: i32,
    /// The menu's window id.
    pub(crate) container_id: i32,
}

/// The open merchant menus by player connection.
#[derive(Debug, Default)]
pub(crate) struct MerchantSessions {
    open: BTreeMap<ConnectionId, MerchantSession>,
}

impl MerchantSessions {
    /// The session of `player`, if any.
    pub(crate) fn get(&self, player: ConnectionId) -> Option<&MerchantSession> {
        self.open.get(&player)
    }

    /// The session of `player`, removed.
    fn remove(&mut self, player: ConnectionId) -> Option<MerchantSession> {
        self.open.remove(&player)
    }

    /// Opens a session.
    fn insert(&mut self, player: ConnectionId, session: MerchantSession) {
        self.open.insert(player, session);
    }

    /// Every player with a merchant menu open.
    fn connections(&self) -> Vec<ConnectionId> {
        self.open.keys().copied().collect()
    }
}

/// The merchant registry name of a villager profession id.
fn profession_name(id: u32) -> &'static str {
    plank_data::registry::static_registry(VILLAGER_PROFESSION)
        .and_then(|registry| registry.entry(id))
        .unwrap_or("minecraft:none")
}

/// The registry name of a villager type id.
fn type_name(id: u32) -> &'static str {
    plank_data::registry::static_registry(VILLAGER_TYPE)
        .and_then(|registry| registry.entry(id))
        .unwrap_or("minecraft:plains")
}

/// The villager state of the stored entity `id`.
fn villager_state(state: &mut ServerState, id: i32) -> Option<&mut VillagerState> {
    match state
        .block_changes
        .context
        .entities
        .get_mut(id)
        .map(|entity| &mut entity.kind)
    {
        Some(EntityKind::Mob(mob)) => match &mut mob.species {
            Species::Villager(villager) => Some(villager),
            _ => None,
        },
        _ => None,
    }
}

/// The trader state of the stored entity `id`.
fn trader_state(state: &mut ServerState, id: i32) -> Option<&mut TraderState> {
    match state
        .block_changes
        .context
        .entities
        .get_mut(id)
        .map(|entity| &mut entity.kind)
    {
        Some(EntityKind::Mob(mob)) => match &mut mob.species {
            Species::WanderingTrader(trader) => Some(trader),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `merchant` is an entity whose trading player is `player`: the interaction just
/// started a trade.
pub(crate) fn trading_started(state: &ServerState, merchant: i32, player: i32) -> bool {
    let Some(EntityKind::Mob(mob)) = state
        .block_changes
        .context
        .entities
        .get(merchant)
        .map(|entity| &entity.kind)
    else {
        return false;
    };
    match &mob.species {
        Species::Villager(villager) => villager.trading_player == Some(player),
        Species::WanderingTrader(trader) => trader.trading_player == Some(player),
        _ => false,
    }
}

/// The title of a villager's merchant screen: `entity.minecraft.villager.<profession>`.
fn villager_title(profession: u32) -> TextComponent {
    let path = profession_name(profession)
        .strip_prefix("minecraft:")
        .unwrap_or("none");
    TextComponent::translatable(format!("entity.minecraft.villager.{path}"), Vec::new())
}

/// Whether the stored entity is a villager (as opposed to a wandering trader).
fn is_villager(state: &ServerState, merchant: i32) -> bool {
    matches!(
        state
            .block_changes
            .context
            .entities
            .get(merchant)
            .map(|entity| &entity.kind),
        Some(EntityKind::Mob(mob)) if matches!(&mob.species, Species::Villager(_))
    )
}

/// The offers of an entity, generating the missing list first (`getOffers`'s lazy
/// `updateTrades`).
pub(crate) fn ensure_offers(state: &mut ServerState, merchant: i32) {
    if is_villager(state, merchant) {
        let missing =
            villager_state(state, merchant).is_some_and(|villager| villager.offers.is_none());
        if missing {
            if let Some(villager) = villager_state(state, merchant) {
                villager.offers = Some(MerchantOffers::new());
            }
            update_villager_trades(state, merchant);
        }
    } else {
        let missing = trader_state(state, merchant).is_some_and(|trader| trader.offers.is_none());
        if !missing {
            return;
        }
        if let Some(trader) = trader_state(state, merchant) {
            trader.offers = Some(MerchantOffers::new());
        }
        for set in [
            "minecraft:wandering_trader/buying",
            "minecraft:wandering_trader/uncommon",
            "minecraft:wandering_trader/common",
        ] {
            add_trade_set(state, merchant, set);
        }
    }
}

/// `Villager.updateTrades` for the current level: appends the profession's trade set.
fn update_villager_trades(state: &mut ServerState, merchant: i32) {
    let Some((profession, level, villager_type)) =
        villager_state(state, merchant).map(|villager| {
            (
                villager.data.profession,
                villager.data.level,
                villager.data.villager_type,
            )
        })
    else {
        return;
    };
    let name = profession_name(profession);
    let Some(set) = trade_data().profession_trade_set(name, level) else {
        return;
    };
    let set = set.to_owned();
    add_trade_set_with(
        state,
        merchant,
        &set,
        profession,
        level,
        type_name(villager_type),
    );
}

/// `addOffersFromTradeSet` for one wandering-trader set.
fn add_trade_set(state: &mut ServerState, merchant: i32, set: &str) {
    add_trade_set_with(state, merchant, set, 0, 1, "minecraft:plains");
}

/// `AbstractVillager.addOffersFromTradeSet`: generates from the set's own random sequence and
/// appends the offers.
fn add_trade_set_with(
    state: &mut ServerState,
    merchant: i32,
    set: &str,
    profession: u32,
    level: i32,
    villager_type: &'static str,
) {
    let origin = state
        .block_changes
        .context
        .entities
        .get(merchant)
        .map_or(plank_types::BlockPos::new(0, 0, 0), |held| {
            held.base.block_pos()
        });
    let info = MerchantInfo {
        entity: merchant,
        profession: i32::try_from(profession).unwrap_or(i32::MAX),
        level,
        villager_type,
        origin,
    };
    let hooks = Arc::clone(&state.block_changes.context.hooks);
    let scope = state.hook_scope();
    let generator = Arc::clone(&state.world.generator);
    let dimension = crate::game::map::dimension_name(state.world.level);
    let seam =
        crate::game::map::MapSeam::new(generator, &mut state.maps, &mut state.map_index, dimension);
    // `LootContext.Builder.create(tradeSet.randomSequence())` through the one selection
    // the brain's generation shares: the set's own sequence, or the level random.
    let random = trade_set_random(
        set,
        &mut state.block_changes.context.loot_sequences,
        &mut state.block_changes.context.random,
    );
    let offers = add_offers_from_trade_set(set, &info, random, hooks.as_ref(), scope, &seam);
    if offers.is_empty() {
        return;
    }
    let list = if is_villager(state, merchant) {
        villager_state(state, merchant).and_then(|villager| villager.offers.as_mut())
    } else {
        trader_state(state, merchant).and_then(|trader| trader.offers.as_mut())
    };
    if let Some(list) = list {
        for offer in offers {
            list.push(offer);
        }
    }
}

/// `Villager.updateSpecialPrices(player)`: resets every offer's special price, then applies
/// the player's gossip reputation and hero of the village. The call sites are the merchant
/// screen opening (here) and, in vanilla, gossip changes, restocks and hurts of the trading
/// player.
pub(crate) fn update_special_prices(
    state: &mut ServerState,
    connection: ConnectionId,
    merchant: i32,
) {
    let Some((uuid, hero_amplifier)) = state.players.get(&connection).map(|player| {
        (
            player.uuid().as_u128(),
            player
                .living()
                .effects
                .amplifier(effect_id("minecraft:hero_of_the_village")),
        )
    }) else {
        return;
    };
    let reputation =
        villager_state(state, merchant).map_or(0, |villager| villager.player_reputation(uuid));
    let hero_modifier = hero_amplifier.map_or(0.0_f32, |amplifier| {
        #[allow(clippy::cast_precision_loss, reason = "the amplifier is a small int")]
        {
            0.3_f32 + 0.0625_f32 * amplifier as f32
        }
    });
    if let Some(villager) = villager_state(state, merchant)
        && let Some(offers) = &mut villager.offers
    {
        for offer in offers.offers_mut() {
            offer.special_price_diff = 0;
            if offer.ignore_discounts {
                continue;
            }
            if reputation != 0 {
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    reason = "Java's int-to-float multiply and (int) floor"
                )]
                {
                    offer.special_price_diff -=
                        (reputation as f32 * offer.price_multiplier).floor() as i32;
                }
            }
            if hero_modifier > 0.0 {
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    reason = "Java's int-to-float multiply and (int) floor"
                )]
                {
                    let reduction = (hero_modifier * offer.base_cost_a.count as f32).floor() as i32;
                    offer.special_price_diff -= reduction.max(1);
                }
            }
        }
    }
}

/// Before a mob interaction: an adult, living, non-trading villager or trader that is not
/// being offered a spawn egg gets its offers generated, as vanilla's `mobInteract` calls
/// `getOffers()` before deciding to open the screen.
pub(crate) fn prepare_interaction(
    state: &mut ServerState,
    merchant: i32,
    item: plank_items::ItemId,
) {
    let (alive, trading, baby, sleeping) = {
        let Some(entity) = state.block_changes.context.entities.get(merchant) else {
            return;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return;
        };
        let trading = match &mob.species {
            Species::Villager(villager) => villager.is_trading(),
            Species::WanderingTrader(trader) => trader.is_trading(),
            _ => return,
        };
        (
            entity.base.is_alive(),
            trading,
            mob.is_baby(),
            mob.mob.sleeping_pos.is_some(),
        )
    };
    if !alive || trading || baby || sleeping || item.name() == "minecraft:villager_spawn_egg" {
        return;
    }
    ensure_offers(state, merchant);
}

/// The merchant facts the menu shows and the offers packet carries.
fn merchant_data(state: &ServerState, merchant: i32) -> Option<(MerchantData, TextComponent)> {
    let EntityKind::Mob(mob) = &state.block_changes.context.entities.get(merchant)?.kind else {
        return None;
    };
    match &mob.species {
        Species::Villager(villager) => Some((
            MerchantData {
                offers: villager.offers.clone().unwrap_or_default(),
                level: villager.data.level,
                xp: villager.xp,
                can_restock: true,
                show_progress: true,
            },
            villager_title(villager.data.profession),
        )),
        Species::WanderingTrader(trader) => Some((
            MerchantData {
                offers: trader.offers.clone().unwrap_or_default(),
                level: 1,
                xp: 0,
                can_restock: false,
                show_progress: false,
            },
            TextComponent::translatable("entity.minecraft.wandering_trader", Vec::new()),
        )),
        _ => None,
    }
}

/// Opens the merchant screen of `merchant` for the player on `connection`
/// (`openTradingScreen`).
pub(crate) fn open_merchant_screen(
    state: &mut ServerState,
    connection: ConnectionId,
    merchant: i32,
) {
    if state.containers.merchants.get(connection).is_some() {
        return;
    }
    let Some(player_id) = state.players.get(&connection).map(Player::entity_id) else {
        return;
    };
    if !trading_started(state, merchant, player_id) {
        return;
    }
    ensure_offers(state, merchant);
    update_special_prices(state, connection, merchant);
    // The open itself sends the offers; no brain-flagged resend is outstanding.
    if let Some(villager) = villager_state(state, merchant) {
        villager.resend_offers = false;
    }
    let Some((data, title)) = merchant_data(state, merchant) else {
        return;
    };
    if data.offers.is_empty() {
        return;
    }
    let container_id = match state.players.get_mut(&connection) {
        Some(player) => player.inventory_mut().menus.next_container_id(),
        None => return,
    };
    let menu = merchant_menu::new_menu(container_id, data);
    let mut out = MenuOutput::default();
    close_previous_menu(state, connection, &mut out);
    state.containers.merchants.insert(
        connection,
        MerchantSession {
            merchant,
            container_id,
        },
    );
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let menu_state = player_state(player);
    let inv = player.inventory_mut();
    inv.menus
        .set_open(menu, &mut inv.items, None, &menu_state, &mut out);
    deliver_now(state, connection, out);
    let menu_type = merchant_menu::menu_type_id().unwrap_or_default();
    if let Some(player) = state.players.get_mut(&connection) {
        player.send(&OpenScreen {
            container_id: VarInt(container_id),
            menu_type: VarInt(menu_type),
            title,
        });
    }
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, external, _| {
        menus.send_all_data(items, external, &mut out);
    });
    deliver_now(state, connection, out);
    send_offers(state, connection);
}

/// Encodes one `ItemCost` for the offers packet: item, count and the exact component
/// predicate as typed components.
fn encode_item_cost(cost: &ItemCost) -> EncodedItemCost {
    let item = i32::from(cost.item.raw());
    let mut bytes = Vec::new();
    {
        let mut writer = Writer::new(&mut bytes);
        writer.var_int(item);
        writer.var_int(cost.count);
        let added: Vec<_> = cost.components.added().collect();
        if writer.length(added.len()).is_err() {
            return EncodedItemCost::bare(item, cost.count);
        }
        for (component_type, value) in added {
            if component_type.write(&mut writer).is_err()
                || value.write_wire(component_type, &mut writer).is_err()
            {
                return EncodedItemCost::bare(item, cost.count);
            }
        }
    }
    EncodedItemCost::from_wire(bytes)
}

/// Encodes an offer list for the packet.
fn encode_offers(offers: &MerchantOffers) -> Vec<MerchantOffer> {
    offers
        .offers()
        .map(|offer| MerchantOffer {
            buy_a: encode_item_cost(&offer.base_cost_a),
            sell: encode_stack(&offer.result),
            buy_b: offer.cost_b.as_ref().map(encode_item_cost),
            out_of_stock: offer.is_out_of_stock(),
            uses: offer.uses,
            max_uses: offer.max_uses,
            xp: offer.xp,
            special_price_diff: offer.special_price_diff,
            price_multiplier: offer.price_multiplier,
            demand: offer.demand,
        })
        .collect()
}

/// Sends `ClientboundMerchantOffersPacket` with the merchant's current list and level state.
fn send_offers(state: &mut ServerState, connection: ConnectionId) {
    let Some(session) = state.containers.merchants.get(connection).copied() else {
        return;
    };
    let Some((data, _)) = merchant_data(state, session.merchant) else {
        return;
    };
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    player.send(&MerchantOffersPacket {
        container_id: VarInt(session.container_id),
        offers: encode_offers(&data.offers),
        villager_level: VarInt(data.level),
        villager_xp: VarInt(data.xp),
        show_progress: data.show_progress,
        can_restock: data.can_restock,
    });
}

/// `handleSelectTrade`: Paper's `TradeSelectEvent`, then the selection hint and the payment
/// move.
pub(crate) fn select_trade(state: &mut ServerState, connection: ConnectionId, selection: i32) {
    let Some(session) = state.containers.merchants.get(connection).copied() else {
        return;
    };
    if !still_valid(state, connection) {
        return;
    }
    // The selection's costs read the live prices, like the source's shared list.
    sync_live_offers(state, connection, false);
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    let event = TradeSelect {
        player: PlayerRef {
            entity_id: player.entity_id(),
            uuid: player.uuid().as_u128(),
        },
        merchant: session.merchant,
        index: selection,
    };
    let scope = state.hook_scope();
    let cancelled = state
        .block_changes
        .context
        .hooks
        .ask(|hooks| hooks.trade_select(scope, &event))
        .is_cancelled();
    if cancelled {
        resend_menu(state, connection);
        return;
    }
    let mut out = MenuOutput::default();
    {
        let Some(player) = state.players.get_mut(&connection) else {
            return;
        };
        let inv = player.inventory_mut();
        let InventoryState { items, menus, .. } = inv;
        let Some(menu) = menus.open_menu_mut() else {
            return;
        };
        if menu.container_id() != session.container_id {
            return;
        }
        let mut access = plank_game::menu::Access {
            inventory: items,
            local: &mut menu.local,
            external: None,
            local_changed: false,
            local_notifications: 0,
            equipment_sets: 0,
            take_craft: plank_game::menu::TakeCraft::Removed,
            random: None,
        };
        let Some(merchant) = menu.logic.as_merchant() else {
            return;
        };
        merchant.set_selection_hint(&mut access, selection);
        merchant.try_move_items(&menu.core, &mut access, &mut out, selection);
    }
    deliver_now(state, connection, out);
    // The payment write-back's trade-updated sound, gated by the ambient timer.
    play_trade_updated_sound(state, connection, session.merchant);
}

/// Paper's cancel of a trade or selection: the whole menu again.
fn resend_menu(state: &mut ServerState, connection: ConnectionId) {
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, external, _| {
        menus.send_all_data(items, external, &mut out);
    });
    deliver_now(state, connection, out);
}

/// `MerchantContainer.stillValid`: the merchant's trading player is this player, it is alive
/// and within `entity_interaction_range + 4`. Without a merchant session, true for every menu
/// but a merchant's: that one works only with its merchant.
pub(crate) fn still_valid(state: &ServerState, connection: ConnectionId) -> bool {
    let Some(session) = state.containers.merchants.get(connection) else {
        return !state.players.get(&connection).is_some_and(|player| {
            player
                .inventory()
                .menus
                .open_menu()
                .is_some_and(|menu| menu.logic.menu_type() == merchant_menu::menu_type_id())
        });
    };
    let Some(player) = state.players.get(&connection) else {
        return false;
    };
    let Some(entity) = state.block_changes.context.entities.get(session.merchant) else {
        return false;
    };
    if !entity.base.is_alive() || entity.base.removal.is_some() {
        return false;
    }
    let trading = match &entity.kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::Villager(villager) => villager.trading_player,
            Species::WanderingTrader(trader) => trader.trading_player,
            _ => None,
        },
        _ => None,
    };
    if trading != Some(player.entity_id()) {
        return false;
    }
    let range = player
        .living()
        .attributes
        .value(plank_game::attribute::definitions::names::ENTITY_INTERACTION_RANGE)
        + MERCHANT_INTERACTION_PADDING;
    let feet = player.pos();
    let eyes = Vec3::new(feet.x, feet.y + STANDING_EYE_HEIGHT, feet.z);
    distance_to_box_squared(&entity.base.bounding_box(), eyes) < range * range
}

/// Clears the merchant's trading player of a session being dropped.
fn clear_trading_player(state: &mut ServerState, merchant: i32, player_id: i32) {
    let Some(EntityKind::Mob(mob)) = state
        .block_changes
        .context
        .entities
        .get_mut(merchant)
        .map(|entity| &mut entity.kind)
    else {
        return;
    };
    match &mut mob.species {
        Species::Villager(villager) if villager.trading_player == Some(player_id) => {
            villager.stop_trading();
            villager.resend_offers = false;
        }
        Species::WanderingTrader(trader) if trader.trading_player == Some(player_id) => {
            trader.trading_player = None;
        }
        _ => {}
    }
}

/// After a merchant menu's `removed` ran (another menu opened, or the client closed it): the
/// session ends and the merchant stops trading.
pub(crate) fn menu_removed(state: &mut ServerState, connection: ConnectionId) {
    let Some(session) = state.containers.merchants.remove(connection) else {
        return;
    };
    if let Some(player_id) = state.players.get(&connection).map(Player::entity_id) {
        clear_trading_player(state, session.merchant, player_id);
    }
}

/// `menu_closed` for a merchant menu: the client closed the screen.
pub(crate) fn menu_closed(state: &mut ServerState, connection: ConnectionId) {
    menu_removed(state, connection);
}

/// Before the quit save: closes the merchant menu with the player gone (payment inputs are
/// dropped) and stops the trade. The player was already taken out of the map.
pub(crate) fn player_left(state: &mut ServerState, connection: ConnectionId, player: &mut Player) {
    let Some(session) = state.containers.merchants.remove(connection) else {
        return;
    };
    let player_id = player.entity_id();
    if player
        .inventory()
        .menus
        .open_menu()
        .is_some_and(|menu| menu.container_id() == session.container_id)
    {
        let mut menu_state = player_state(player);
        menu_state.present = false;
        let mut out = MenuOutput::default();
        let inv = player.inventory_mut();
        inv.menus.close(&mut inv.items, None, &menu_state, &mut out);
        // The connection is gone: only the drops matter.
        out.packets.clear();
        deliver_to(player, &mut state.block_changes.context.events, out);
    }
    clear_trading_player(state, session.merchant, player_id);
}

/// D7 step 6b for merchant menus: forgets sessions whose menu was replaced and closes those
/// that are no longer valid (`stillValid`), like a container's.
pub(crate) fn tick(state: &mut ServerState) {
    let connections = state.containers.merchants.connections();
    for connection in connections {
        // A parked player's menu waits for its own level's tick.
        if state.is_parked(connection) {
            continue;
        }
        let Some(session) = state.containers.merchants.get(connection).copied() else {
            continue;
        };
        let open = state.players.get(&connection).and_then(|player| {
            player
                .inventory()
                .menus
                .open_menu()
                .map(plank_game::menu::Menu::container_id)
        });
        if open != Some(session.container_id) {
            // The menu was replaced: the session ends with it.
            menu_removed(state, connection);
            continue;
        }
        // Brain-side offer changes of this tick's entity phase reach the open menu now.
        sync_live_offers(state, connection, true);
        if still_valid(state, connection) {
            continue;
        }
        let Some(player) = state.players.get(&connection) else {
            continue;
        };
        let menu_state = player_state(player);
        let mut out = MenuOutput::default();
        with_menus(state, connection, |menus, items, external, _| {
            menus.close_open(items, external, &menu_state, &mut out);
        });
        deliver_now(state, connection, out);
        menu_removed(state, connection);
    }
}

/// The facts of a pending result take: the pending record, the active offer and the player.
fn pending_facts(
    state: &mut ServerState,
    connection: ConnectionId,
) -> Option<(PendingTrade, Offer, PlayerRef)> {
    let player = state.players.get_mut(&connection)?;
    let who = PlayerRef {
        entity_id: player.entity_id(),
        uuid: player.uuid().as_u128(),
    };
    let inv = player.inventory_mut();
    let menu = inv.menus.open_menu_mut()?;
    let merchant = menu.logic.as_merchant()?;
    let pending = merchant.pending().cloned()?;
    let offer = merchant.active().cloned()?;
    Some((pending, offer, who))
}

/// Applies a completed trade to the merchant entity: uses were counted by the menu; the
/// experience, level and new offers belong here. Returns whether the villager leveled up.
fn apply_trade(
    state: &mut ServerState,
    connection: ConnectionId,
    merchant: i32,
    completed: &CompletedTrade,
) -> bool {
    let player_id = state.players.get(&connection).map(Player::entity_id);
    if !is_villager(state, merchant) {
        // The wandering trader only rewards orbs, drawing the entity random inside the check.
        if completed.reward_exp && completed.orb {
            let pop_xp = 3 + state.block_changes.context.entity_random.next_int(4);
            spawn_trade_orb(state, merchant, pop_xp);
        }
        return false;
    }
    let mut level_up = false;
    let mut orb_xp = 0;
    if completed.reward_exp {
        let mut pop_xp = 3 + state.block_changes.context.entity_random.next_int(4);
        if let Some(villager) = villager_state(state, merchant) {
            villager.xp = villager.xp.wrapping_add(completed.xp);
            villager.last_traded_player = player_id;
            if villager.should_increase_level() {
                villager.increase_level();
                level_up = true;
                pop_xp += 5;
            }
        }
        if level_up {
            update_villager_trades(state, merchant);
            // `updateTrades` refreshes the special prices of the trading player.
            update_special_prices(state, connection, merchant);
            add_regeneration(state, merchant);
        }
        if completed.orb {
            orb_xp = pop_xp;
        }
    }
    if orb_xp > 0 {
        spawn_trade_orb(state, merchant, orb_xp);
    }
    level_up
}

/// `addEffect(new MobEffectInstance(REGENERATION, 200, 0))`: a direct effect-map add (the
/// effect event is not hooked).
fn add_regeneration(state: &mut ServerState, merchant: i32) {
    let Some(EntityKind::Mob(mob)) = state
        .block_changes
        .context
        .entities
        .get_mut(merchant)
        .map(|entity| &mut entity.kind)
    else {
        return;
    };
    let regeneration = effect_id("minecraft:regeneration");
    mob.living
        .effects
        .add(MobEffectInstance::new(regeneration, 200, 0));
}

/// `level.addFreshEntity(new ExperienceOrb(...))`: one orb with the whole value at the
/// merchant's position (half a block above its feet).
fn spawn_trade_orb(state: &mut ServerState, merchant: i32, value: i32) {
    if value <= 0 {
        return;
    }
    let Some(pos) = state
        .block_changes
        .context
        .entities
        .get(merchant)
        .map(|entity| entity.base.pos)
    else {
        return;
    };
    let at = Vec3::new(pos.x, pos.y + 0.5, pos.z);
    let mut world = state.level_blocks();
    orb::add_one(&mut world, at, value);
    drop(world);
    state.drain_entity_events();
}

/// The merchant's voice pitch (`getVoicePitch`): two floats drawn from the entity
/// random, scaled by the type factor — drawn where the source draws it, inside the
/// sound call, so the shared stream advances as officially.
fn merchant_voice_pitch(state: &mut ServerState, merchant: i32) -> f32 {
    let (baby, type_id) =
        state
            .block_changes
            .context
            .entities
            .get(merchant)
            .map_or((false, 0), |entity| {
                let baby = match &entity.kind {
                    EntityKind::Mob(mob) => mob.is_baby(),
                    _ => false,
                };
                (baby, entity.base.type_id)
            });
    plank_game::entity::mob::living::voice_pitch(
        &mut state.block_changes.context.entity_random,
        baby,
    ) * plank_game::entity::mob::living::pitch_factor(type_id)
}

/// Plays `sound` at the merchant for everyone nearby at `pitch`.
fn play_merchant_sound_at(state: &mut ServerState, merchant: i32, sound: &str, pitch: f32) {
    let Some(sound) = sound_id(sound) else {
        return;
    };
    let Some(pos) = state
        .block_changes
        .context
        .entities
        .get(merchant)
        .map(|entity| entity.base.pos)
    else {
        return;
    };
    state
        .block_changes
        .context
        .events
        .entities
        .push(EntityEvent::Sound {
            sound,
            source: SoundSource::Neutral,
            pos,
            volume: 1.0,
            pitch,
            except: None,
        });
    state.drain_entity_events();
}

/// What the trade event answered for a pending result take.
pub(crate) enum TradeAnswer {
    /// No result was taken.
    NoTake,
    /// The event was cancelled, or the offer is gone.
    Refused,
    /// The trade goes on, as the event left it.
    Allowed(Box<(PendingTrade, TradeChange)>),
}

/// The cursor and the inventory as they were before a click on a merchant screen.
pub(crate) struct BeforeTake {
    carried: ItemStack,
    items: Vec<Option<ItemStack>>,
}

/// [`BeforeTake`] of a player who is trading.
pub(crate) fn before_take(state: &ServerState, connection: ConnectionId) -> Option<BeforeTake> {
    state.containers.merchants.get(connection)?;
    let inventory = state.players.get(&connection)?.inventory();
    Some(BeforeTake {
        carried: inventory.menus.open_menu()?.core.carried.clone(),
        items: (0..CONTAINER_SIZE)
            .map(|slot| inventory.items.stack(slot))
            .collect(),
    })
}

/// Whether the open merchant menu holds a result take that is not settled yet.
fn take_is_pending(state: &mut ServerState, connection: ConnectionId) -> bool {
    state
        .players
        .get_mut(&connection)
        .and_then(|player| player.inventory_mut().menus.open_menu_mut())
        .and_then(|menu| menu.logic.as_merchant())
        .is_some_and(|merchant| merchant.pending().is_some())
}

/// Fires the trade event for a pending result take; `None` without a merchant screen.
pub(crate) fn ask_pending_trade(
    state: &mut ServerState,
    connection: ConnectionId,
) -> Option<TradeAnswer> {
    state.containers.merchants.get(connection)?;
    // Brain-side changes since the last tick reach the menu before the trade reads it.
    sync_live_offers(state, connection, false);
    let Some((pending, offer, who)) = pending_facts(state, connection) else {
        // A take whose offer is gone by now is no trade: the result goes back.
        return Some(if take_is_pending(state, connection) {
            TradeAnswer::Refused
        } else {
            TradeAnswer::NoTake
        });
    };
    let merchant = state.containers.merchants.get(connection)?.merchant;
    let event = PlayerTrade {
        player: who,
        merchant,
        offer: offer.clone(),
        increase_trade_uses: true,
        reward_exp: true,
    };
    let scope = state.hook_scope();
    let decision = state
        .block_changes
        .context
        .hooks
        .ask(|hooks| hooks.player_trade(scope, &event));
    let change = match decision {
        plank_game::hooks::Decision::Cancel => return Some(TradeAnswer::Refused),
        plank_game::hooks::Decision::Allow => TradeChange {
            offer: None,
            increase_trade_uses: true,
            reward_exp: true,
        },
        plank_game::hooks::Decision::Modify(change) => change,
    };
    Some(TradeAnswer::Allowed(Box::new((pending, change))))
}

/// Finishes a pending result take of a repeating click: the trade event, then the trade or
/// Paper's refusal. Returns the trade when one took place.
pub(crate) fn process_pending_trade(
    state: &mut ServerState,
    connection: ConnectionId,
) -> Option<CompletedTrade> {
    let answer = ask_pending_trade(state, connection);
    finish_pending_trade(state, connection, answer, None)
}

/// Carries out what the trade event answered. `before` is what a refusal gives back.
#[allow(clippy::too_many_lines, reason = "one pending-trade sequence")]
pub(crate) fn finish_pending_trade(
    state: &mut ServerState,
    connection: ConnectionId,
    answer: Option<TradeAnswer>,
    before: Option<&BeforeTake>,
) -> Option<CompletedTrade> {
    let session = state.containers.merchants.get(connection).copied()?;
    let (pending, change) = match answer? {
        TradeAnswer::NoTake => {
            // The click's own result sync may ask for the trade-updated sound.
            play_trade_updated_sound(state, connection, session.merchant);
            return None;
        }
        TradeAnswer::Refused => {
            refuse_trade(state, connection, before);
            return None;
        }
        TradeAnswer::Allowed(allowed) => *allowed,
    };
    let outcome = with_menus(state, connection, |menus, items, _external, _| {
        let menu = menus.open_menu_mut()?;
        let mut out = MenuOutput::default();
        let completed = {
            let mut access = plank_game::menu::Access {
                inventory: &mut *items,
                local: &mut menu.local,
                external: None,
                local_changed: false,
                local_notifications: 0,
                equipment_sets: 0,
                take_craft: plank_game::menu::TakeCraft::Removed,
                random: None,
            };
            let merchant = menu.logic.as_merchant()?;
            merchant.complete_trade(
                &menu.core,
                &mut access,
                change.offer.as_ref(),
                change.increase_trade_uses,
                change.reward_exp,
            )
        };
        if completed.is_some() {
            menus.broadcast_changes(items, None, &mut out);
        }
        Some((completed, out))
    });
    let Some(Some((Some(completed), out))) = outcome else {
        refuse_trade(state, connection, before);
        return None;
    };
    deliver_now(state, connection, out);
    // The merchant's own copy of the list gets the counted uses back.
    sync_offers_back(state, connection, session.merchant);
    // `notifyTrade` resets the ambient timer before the experience is rewarded.
    notify_trade(state, session.merchant);
    let level_up = apply_trade(state, connection, session.merchant, &completed);
    // `MerchantResultSlot.checkTakeAchievements`: the result as the slot showed it.
    if pending.crafted > 0 {
        state.award_stat(
            connection,
            plank_game::stat::StatKey::new(
                plank_game::stat::StatKind::Crafted,
                completed.result.item().name(),
            ),
            pending.crafted,
        );
    }
    // `AbstractVillager.notifyTrade`: the traded-with-villager statistic and the trigger.
    state.award_stat(
        connection,
        plank_game::stat::StatKey::custom(plank_game::stat::custom::TRADED_WITH_VILLAGER),
        1,
    );
    state.trigger(
        connection,
        crate::game::advancements::TriggerEvent::VillagerTrade,
    );
    // `MerchantMenu.playTradeSound` of a quick move is `Level.playLocalSound`, which does
    // nothing on a server, and is asked only there: nobody hears it.
    if level_up {
        refresh_menu_data(state, connection, session.merchant);
        send_offers(state, connection);
    }
    // The next result is assembled from what is left of the payment.
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, external, _| {
        menus.broadcast_changes(items, external, &mut out);
    });
    deliver_now(state, connection, out);
    play_trade_updated_sound(state, connection, session.merchant);
    // Paper's `QUICK_MOVE` loop on the result slot repeats while the slot still holds the
    // same item as the one taken (the result is recomputed from the payment left): finish the
    // next take as well.
    repeat_quick_move(state, connection, &completed, pending.quick_move);
    Some(completed)
}

/// `doClick`'s throw of a whole stack (Ctrl+Q) takes and drops the result again while the
/// slot refills with the same item. The first take is `first`; each further one trades when
/// it is taken.
pub(crate) fn repeat_throw(
    state: &mut ServerState,
    connection: ConnectionId,
    first: &CompletedTrade,
) {
    loop {
        if !state
            .players
            .get(&connection)
            .is_some_and(|player| player_state(player).can_drop_items())
        {
            return;
        }
        let taken = with_menus(state, connection, |menus, _items, _external, _| {
            let menu = menus.open_menu_mut()?;
            let stack = menu.local[merchant_menu::SLOT_RESULT]
                .stack()
                .filter(|stack| stack.is_same_item(&first.result))?
                .clone();
            // Every take asks for what the first one did.
            let asked = first.result.count().min(stack.count());
            menu.logic.as_merchant()?.take_again(asked).then_some(stack)
        });
        let Some(stack) = taken.flatten() else {
            return;
        };
        if process_pending_trade(state, connection).is_none()
            || !drop_result(state, connection, stack)
        {
            return;
        }
    }
}

/// Throws a taken result, as `player.drop` does after the trade; `false` when
/// `player.drop_item` refuses, which gives the stack back.
pub(crate) fn drop_result(
    state: &mut ServerState,
    connection: ConnectionId,
    stack: ItemStack,
) -> bool {
    let Some(player) = state.players.get(&connection) else {
        return false;
    };
    let who = PlayerRef {
        entity_id: player.entity_id(),
        uuid: player.uuid().as_u128(),
    };
    if state.drop_refused(who, ItemRef::of(&stack)) {
        state.put_back(connection, stack, true);
        return false;
    }
    let mut out = MenuOutput::default();
    out.push_drop(ItemDrop {
        stack,
        thrown_from_hand: true,
        predicted: true,
    });
    deliver_now(state, connection, out);
    true
}

/// The yes/no trade sounds of a merchant (`getTradeUpdatedSound`):
/// the villager's or the wandering trader's.
fn trade_sound_names(state: &ServerState, merchant: i32) -> (&'static str, &'static str) {
    if is_villager(state, merchant) {
        (
            "minecraft:entity.villager.yes",
            "minecraft:entity.villager.no",
        )
    } else {
        (
            "minecraft:entity.wandering_trader.yes",
            "minecraft:entity.wandering_trader.no",
        )
    }
}

/// The merchant's `ambientSoundTime` and `getAmbientSoundInterval`.
fn merchant_ambient(state: &ServerState, merchant: i32) -> Option<(i32, i32)> {
    let EntityKind::Mob(mob) = &state.block_changes.context.entities.get(merchant)?.kind else {
        return None;
    };
    Some((
        mob.mob.body.ambient_sound_time,
        plank_game::entity::mob::sounds::ambient_interval(mob),
    ))
}

/// Sets the merchant's `ambientSoundTime`.
fn set_merchant_ambient(state: &mut ServerState, merchant: i32, value: i32) {
    if let Some(EntityKind::Mob(mob)) = state
        .block_changes
        .context
        .entities
        .get_mut(merchant)
        .map(|entity| &mut entity.kind)
    {
        mob.mob.body.ambient_sound_time = value;
    }
}

/// `AbstractVillager.notifyTrade`'s timer part: a completed trade resets the ambient
/// timer, which silences the trade-updated sound of the payment write-back that follows.
fn notify_trade(state: &mut ServerState, merchant: i32) {
    if let Some((_, interval)) = merchant_ambient(state, merchant) {
        set_merchant_ambient(state, merchant, -interval);
    }
}

/// `AbstractVillager.notifyTradeUpdated`: when the menu's result sync asks for the
/// trade-updated sound and the ambient timer is more than 20 ticks past its reset,
/// reset it and play yes/no for the result's emptiness.
fn play_trade_updated_sound(state: &mut ServerState, connection: ConnectionId, merchant: i32) {
    let updated = state
        .players
        .get_mut(&connection)
        .and_then(|player| player.inventory_mut().menus.open_menu_mut())
        .and_then(|menu| menu.logic.as_merchant())
        .and_then(merchant_menu::MerchantMenu::take_trade_updated);
    let Some(valid) = updated else {
        return;
    };
    let Some((time, interval)) = merchant_ambient(state, merchant) else {
        return;
    };
    if time > -interval + 20 {
        set_merchant_ambient(state, merchant, -interval);
        let (yes, no) = trade_sound_names(state, merchant);
        // `makeSound`: the voice pitch is drawn here, at the official point.
        let pitch = merchant_voice_pitch(state, merchant);
        play_merchant_sound_at(state, merchant, if valid { yes } else { no }, pitch);
    }
}

/// Drops a pending trade-updated sound request without playing it (a resync ahead of a
/// take or a selection: the operation that follows consumes its own request).
fn clear_trade_updated(state: &mut ServerState, connection: ConnectionId) {
    let _ = state
        .players
        .get_mut(&connection)
        .and_then(|player| player.inventory_mut().menus.open_menu_mut())
        .and_then(|menu| menu.logic.as_merchant())
        .map(merchant_menu::MerchantMenu::take_trade_updated);
}

/// Re-arms and finishes the next take of Paper's repeated quick move (see
/// [`process_pending_trade`]).
fn repeat_quick_move(
    state: &mut ServerState,
    connection: ConnectionId,
    completed: &CompletedTrade,
    quick_move: bool,
) {
    if !quick_move {
        return;
    }
    let repeats = with_menus(state, connection, |menus, _items, _external, _| {
        let menu = menus.open_menu_mut()?;
        let same = menu.local[merchant_menu::SLOT_RESULT]
            .stack()
            .is_some_and(|stack| stack.is_same_item(&completed.result));
        if same && let Some(merchant) = menu.logic.as_merchant() {
            merchant.set_pending(PendingTrade {
                offer: completed.offer,
                quick_move: true,
                crafted: completed.result.count(),
            });
        }
        Some(same)
    });
    if repeats.flatten() == Some(true) {
        process_pending_trade(state, connection);
    }
}

/// `Villager.updateSpecialPrices`'s menu half: the brain changed the merchant's live
/// offers (restock, catch-up demand, gossip, a reputation event) — copy them into the
/// open menu, recompute the result from the payment slots (`menu.updateSellItem`) and
/// resend the offers packet, as the source does at each such update. Runs when the brain
/// flagged the trading player's prices, or when the live list diverges from the menu's
/// copy for any other reason; without either, the menu already matches and nothing is
/// sent (an ordinary trade neither flags nor diverges once its use is synced back). The
/// packet is skipped for an empty list. `sound` plays the trade-updated sound the
/// result recompute asks for (the tick resync: the source's `updateSellItem` does);
/// ahead of a take or a selection the request is dropped instead, because that
/// operation consumes its own. Returns whether anything was applied.
pub(crate) fn sync_live_offers(
    state: &mut ServerState,
    connection: ConnectionId,
    sound: bool,
) -> bool {
    let Some(session) = state.containers.merchants.get(connection).copied() else {
        return false;
    };
    let flagged = villager_state(state, session.merchant)
        .is_some_and(|villager| std::mem::take(&mut villager.resend_offers));
    let Some((data, _)) = merchant_data(state, session.merchant) else {
        return false;
    };
    let current = state
        .players
        .get_mut(&connection)
        .and_then(|player| player.inventory_mut().menus.open_menu_mut())
        .and_then(|menu| menu.logic.as_merchant())
        .map(|merchant| merchant.data().clone());
    let Some(current) = current else {
        return false;
    };
    if !flagged && current.offers == data.offers {
        return false;
    }
    let send = !data.offers.is_empty();
    let mut out = MenuOutput::default();
    let applied = with_menus(state, connection, |menus, items, _external, _| {
        let Some(menu) = menus.open_menu_mut() else {
            return false;
        };
        if menu.container_id() != session.container_id {
            return false;
        }
        {
            let mut access = plank_game::menu::Access {
                inventory: &mut *items,
                local: &mut menu.local,
                external: None,
                local_changed: false,
                local_notifications: 0,
                equipment_sets: 0,
                take_craft: plank_game::menu::TakeCraft::Removed,
                random: None,
            };
            let Some(merchant) = menu.logic.as_merchant() else {
                return false;
            };
            merchant.set_data(data.clone());
            merchant.update_sell_item(&mut access);
        }
        menus.broadcast_changes(items, None, &mut out);
        true
    });
    if applied != Some(true) {
        return false;
    }
    deliver_now(state, connection, out);
    if sound {
        play_trade_updated_sound(state, connection, session.merchant);
    } else {
        clear_trade_updated(state, connection);
    }
    if send {
        send_offers(state, connection);
    }
    true
}

/// `onReputationEventFrom`'s price tail after a witnessed kill, run from the death
/// handling in its own tick: recompute the trading witness's special prices, update the
/// open menu's sell item (its slot packet waits for the menu broadcast, as vanilla's
/// `ServerPlayer.tick` does), play the trade-updated sound and resend the offers.
pub(crate) fn refresh_prices_after_witnessed_kill(
    state: &mut ServerState,
    merchant: i32,
    player: i32,
) {
    let Some(connection) = state.connection_of(player) else {
        return;
    };
    if state.containers.merchants.get(connection).is_none() {
        return;
    }
    update_special_prices(state, connection, merchant);
    let Some((data, _)) = merchant_data(state, merchant) else {
        return;
    };
    let updated = with_menus(state, connection, |menus, items, _external, _| {
        let Some(menu) = menus.open_menu_mut() else {
            return false;
        };
        let mut access = plank_game::menu::Access {
            inventory: items,
            local: &mut menu.local,
            external: None,
            local_changed: false,
            local_notifications: 0,
            equipment_sets: 0,
            take_craft: plank_game::menu::TakeCraft::Removed,
            random: None,
        };
        let Some(merchant_menu) = menu.logic.as_merchant() else {
            return false;
        };
        merchant_menu.set_data(data);
        merchant_menu.update_sell_item(&mut access);
        true
    });
    if updated != Some(true) {
        return;
    }
    play_trade_updated_sound(state, connection, merchant);
    send_offers(state, connection);
}

/// Copies the entity's offers, level and experience into the open menu (after a level-up).
fn refresh_menu_data(state: &mut ServerState, connection: ConnectionId, merchant: i32) {
    let Some((data, _)) = merchant_data(state, merchant) else {
        return;
    };
    if let Some(player) = state.players.get_mut(&connection)
        && let Some(menu) = player.inventory_mut().menus.open_menu_mut()
        && let Some(merchant_menu) = menu.logic.as_merchant()
    {
        merchant_menu.set_data(data);
    }
}

/// Paper's refused trade: the taken stack is emptied wherever the click put it (`before`
/// gives back the cursor and the inventory), the result slot fills again from the untouched
/// payment (`Slot.setChanged`, `updateSellItem`, with its trade-updated sound), and the menu
/// and the offers are sent again.
pub(crate) fn refuse_trade(
    state: &mut ServerState,
    connection: ConnectionId,
    before: Option<&BeforeTake>,
) {
    clear_trade_updated(state, connection);
    if let Some(player) = state.players.get_mut(&connection) {
        let inventory = player.inventory_mut();
        if let Some(before) = before {
            for (slot, stack) in before.items.iter().enumerate() {
                if let Some(stack) = stack
                    && inventory.items.stack(slot).as_ref() != Some(stack)
                {
                    inventory.items.set_stack(slot, stack.clone());
                }
            }
        }
        if let Some(menu) = inventory.menus.open_menu_mut() {
            if let Some(before) = before {
                menu.core.carried = before.carried.clone();
            }
            if let Some(merchant_menu) = menu.logic.as_merchant() {
                merchant_menu.take_pending();
            }
        }
    }
    // The full send that recomputes the derived slots: the merchant's result.
    let mut out = MenuOutput::default();
    with_menus(state, connection, |menus, items, external, _| {
        menus.broadcast_full_state(items, external, &mut out);
    });
    deliver_now(state, connection, out);
    if let Some(merchant) = state
        .containers
        .merchants
        .get(connection)
        .map(|s| s.merchant)
    {
        play_trade_updated_sound(state, connection, merchant);
    }
    send_offers(state, connection);
}

/// Copies the menu's offer list (with the counted uses and special prices) back to the
/// merchant entity.
fn sync_offers_back(state: &mut ServerState, connection: ConnectionId, merchant: i32) {
    let Some(data) = state
        .players
        .get_mut(&connection)
        .and_then(|player| player.inventory_mut().menus.open_menu_mut())
        .and_then(|menu| menu.logic.as_merchant())
        .map(|menu| menu.data().clone())
    else {
        return;
    };
    if let Some(villager) = villager_state(state, merchant) {
        villager.offers = Some(data.offers);
    } else if let Some(trader) = trader_state(state, merchant) {
        trader.offers = Some(data.offers);
    }
}

#[cfg(test)]
mod tests;
