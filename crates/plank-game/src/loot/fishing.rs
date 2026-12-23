//! The fishing loot tables (`gameplay/fishing` and its `fish`, `junk` and `treasure` sub-tables)
//! as the vanilla data defines them.
//!
//! A catch rolls `gameplay/fishing` with the hook as `this` (the `fishing_hook` predicate reads
//! its open-water flag) and luck; the three sub-tables are `loot_table` entries rolled with
//! the same random. They are held with the entity and gift
//! tables, so [`super::entity::roll`] finds them under their ids.

/// The id of the table a catch rolls.
pub const FISHING_TABLE: &str = "minecraft:gameplay/fishing";
