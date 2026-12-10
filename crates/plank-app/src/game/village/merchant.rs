//! The merchant menu on the application side (M11e SK-W): the open session per player and the
//! two packet routes. ME fills it.

use std::collections::BTreeMap;

/// The clientbound offers packet id (`minecraft:merchant_offers`).
pub(crate) const MERCHANT_OFFERS_PACKET: i32 =
    plank_protocol::ids::play::clientbound::MERCHANT_OFFERS;
/// The serverbound trade selection packet id (`minecraft:select_trade`).
pub(crate) const SELECT_TRADE_PACKET: i32 = plank_protocol::ids::play::serverbound::SELECT_TRADE;

/// One open merchant menu: the merchant entity the session trades with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MerchantSession {
    /// The merchant entity id.
    pub(crate) merchant: i32,
}

/// The open merchant menus by player entity id. Neutral until ME opens them.
#[derive(Debug, Default)]
pub(crate) struct MerchantSessions {
    open: BTreeMap<i32, MerchantSession>,
}

impl MerchantSessions {
    /// The session of `player`, if any.
    pub(crate) fn get(&self, player: i32) -> Option<&MerchantSession> {
        self.open.get(&player)
    }
}
