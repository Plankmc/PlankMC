//! The interaction entity: an invisible box that records who attacked and used it.
//!
//! The server does nothing with it on its own: [`Interaction`] holds its size, whether a
//! click on it gets a response, and the last player that attacked it and the last one that
//! used it, each with the game time of the click.

use plank_nbt::{Compound, Tag};

use super::EntityBase;
use super::data::{self, DataValue, sync_air_and_name};
use super::item::uuid_tag;

/// The keys an interaction owns, besides the common entity keys.
pub const KEYS: &[&str] = &["width", "height", "attack", "interaction", "response"];

/// The default width and height.
pub const DEFAULT_SIZE: f32 = 1.0;

/// The eye height as a fraction of the height.
pub const EYE_HEIGHT_FACTOR: f32 = 0.85;

/// One click: who and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerAction {
    /// The player's UUID.
    pub player: u128,
    /// The level's game time.
    pub timestamp: i64,
}

impl PlayerAction {
    fn decode(tag: &Tag) -> Option<Self> {
        let parts = tag.as_compound()?;
        // Four integers, any extra ones ignored. Every numeric collection reads, but one
        // element that is not a number fails the whole list.
        #[allow(clippy::cast_possible_truncation, reason = "Java's (int) of a long")]
        let words: Vec<u32> = match parts.get("player")? {
            Tag::IntArray(values) => values.iter().map(|v| v.cast_unsigned()).collect(),
            Tag::ByteArray(values) => values
                .iter()
                .map(|&v| i32::from(v).cast_unsigned())
                .collect(),
            Tag::LongArray(values) => values.iter().map(|&v| (v as i32).cast_unsigned()).collect(),
            Tag::List(values) => values
                .iter()
                .map(|v| int_value(v).map(i32::cast_unsigned))
                .collect::<Option<_>>()?,
            _ => return None,
        };
        let player = words
            .get(..4)?
            .iter()
            .fold(0u128, |uuid, &word| uuid << 32 | u128::from(word));
        let timestamp = long_value(parts.get("timestamp")?)?;
        Some(Self { player, timestamp })
    }

    fn encode(self) -> Compound {
        Compound::new()
            .with("player", uuid_tag(self.player))
            .with("timestamp", self.timestamp)
    }
}

/// The codec's `intValue` of a number: a fraction is cut toward zero.
#[allow(clippy::cast_possible_truncation, reason = "Java's saturating (int)")]
fn int_value(tag: &Tag) -> Option<i32> {
    match *tag {
        Tag::Float(v) => Some(v as i32),
        Tag::Double(v) => Some(v as i32),
        _ => tag.to_int(),
    }
}

/// The codec's `longValue` of a number: a fraction is cut toward zero.
#[allow(clippy::cast_possible_truncation, reason = "Java's saturating (long)")]
fn long_value(tag: &Tag) -> Option<i64> {
    match *tag {
        Tag::Double(v) => Some(v as i64),
        _ => tag.to_long(),
    }
}

/// An interaction entity's own state.
#[derive(Debug, Clone, PartialEq)]
pub struct Interaction {
    /// `width`.
    pub width: f32,
    /// `height`.
    pub height: f32,
    /// `response`: whether the client swings and an attack makes its sound.
    pub response: bool,
    /// `attack`: the last attack.
    pub attack: Option<PlayerAction>,
    /// `interaction`: the last use.
    pub interaction: Option<PlayerAction>,
}

impl Default for Interaction {
    fn default() -> Self {
        Self {
            width: DEFAULT_SIZE,
            height: DEFAULT_SIZE,
            response: false,
            attack: None,
            interaction: None,
        }
    }
}

impl Interaction {
    /// Loads `stored`: a missing or unreadable key takes its default, so a record of a click
    /// that the compound lacks is forgotten.
    pub fn read(&mut self, stored: &Compound) {
        *self = Self {
            width: stored.float("width").unwrap_or(DEFAULT_SIZE),
            height: stored.float("height").unwrap_or(DEFAULT_SIZE),
            response: stored.boolean("response").unwrap_or(false),
            attack: stored.get("attack").and_then(PlayerAction::decode),
            interaction: stored.get("interaction").and_then(PlayerAction::decode),
        };
    }

    /// Writes the interaction's keys into `out`, after the common entity keys.
    pub fn write(&self, out: &mut Compound) {
        // A zero of either sign is saved as positive zero.
        let float = |v: f32| Tag::Float(if v == 0.0 { 0.0 } else { v });
        out.insert("width", float(self.width));
        out.insert("height", float(self.height));
        if let Some(attack) = self.attack {
            out.insert("attack", attack.encode());
        }
        if let Some(interaction) = self.interaction {
            out.insert("interaction", interaction.encode());
        }
        out.insert("response", self.response);
    }

    /// Mirrors the state into the synced data and the box of `base`.
    pub fn sync(&self, base: &mut EntityBase) {
        sync_air_and_name(base);
        base.width = self.width;
        base.height = self.height;
        let type_id = base.type_id;
        for (name, value) in [
            ("DATA_WIDTH_ID", self.width),
            ("DATA_HEIGHT_ID", self.height),
        ] {
            if let Some(index) = data::index(type_id, name) {
                base.data.set_float(type_id, index, value);
            }
        }
        if let Some(index) = data::index(type_id, "DATA_RESPONSE_ID") {
            let response = DataValue::Boolean(self.response);
            base.data.set_typed(type_id, index, response);
        }
    }

    /// The eye height above the feet.
    pub fn eye_height(&self) -> f32 {
        self.height * EYE_HEIGHT_FACTOR
    }

    /// Records an attack by `player` at `game_time`.
    pub const fn record_attack(&mut self, player: u128, game_time: i64) {
        self.attack = Some(PlayerAction {
            player,
            timestamp: game_time,
        });
    }

    /// Records a use by `player` at `game_time`.
    pub const fn record_interaction(&mut self, player: u128, game_time: i64) {
        self.interaction = Some(PlayerAction {
            player,
            timestamp: game_time,
        });
    }
}

#[cfg(test)]
mod tests;
