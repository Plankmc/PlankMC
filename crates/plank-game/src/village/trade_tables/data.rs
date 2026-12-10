//! The trade table data (M11e TR): the registered trade sets and their entries.
//!
//! TR fills this with the 26.3 default tables (`TradeSets` registers three wandering-trader
//! sets and five levels for each profession) and the experimental-feature gating.

/// One trade set: a pool of trades with its count rule. TR adds the entries and the count.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TradeSet {}
