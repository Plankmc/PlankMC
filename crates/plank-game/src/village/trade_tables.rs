//! Trade tables (M11e TR): the profession and wandering-trader trade pools.
//!
//! The SK-K seam reserves the root and its [`data`] submodule; TR fills the 68 trade sets
//! (three wandering-trader sets and five levels for each of the thirteen professions) and
//! their offer generation.
//!
//! * [`data`]: the trade data read from the server jar and tagged by the resolved tags,
//!   decoded once per version;
//! * `int_provider`: the `ContextIntProvider`/`ContextFloatProvider` subset trades use;
//! * `enchant`: enchantment definitions and the enchanting algorithm;
//! * `functions`: the item modifiers of `given_item_modifier`;
//! * `generate`: offer generation from a trade set, with the Paper acquire hook.
//!
//! The offers themselves and their codec live in [`super::offers`].

pub mod data;
pub mod enchant;
pub(crate) mod functions;
mod generate;
mod int_provider;
#[cfg(test)]
mod tests;

pub use data::{
    IntBounds, ItemFilter, ItemModifier, MerchantPredicate, TagRegistry, TagSet, Trade, TradeCost,
    TradeData, TradeSet, trade_data,
};
pub use generate::{
    MerchantInfo, add_offers_from_trade_set, create_offer, default_max_stack_size,
    trade_set_random, trade_set_sequence,
};
pub use int_provider::{ContextFloatProvider, ContextIntProvider};
