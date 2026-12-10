//! The POI index on the application side (M11e SK-W): the level's loaded sections lent to the
//! game's POI queries. PO fills it.

use plank_game::village::poi::PoiKind;

/// The per-level POI view. Neutral: no type is indexed until PO loads the sections.
#[derive(Debug, Default)]
pub(crate) struct PoiLevel {
    kinds: Vec<PoiKind>,
}

impl PoiLevel {
    /// The indexed POI types.
    pub(crate) fn kinds(&self) -> &[PoiKind] {
        &self.kinds
    }
}
