//! Food and exhaustion (M10 design D28, DM §1.5): `FoodData` with its keys, the 4.0
//! exhaustion chunks (one per tick, cap 40), the shared tick timer (fast regeneration every 10
//! ticks at food 20 with saturation, slow every 80 at ≥ 18, starvation every 80 at 0 by
//! difficulty) and Paper's regeneration exhaustion.
//!
//! W0 stub: the fields and the stub codec. FO (W3) fills the rules.

use plank_nbt::Compound;

use super::RawKeys;

/// The keys of `FoodData`.
pub const KEYS: [&str; 4] = [
    "foodLevel",
    "foodTickTimer",
    "foodSaturationLevel",
    "foodExhaustionLevel",
];
/// `FoodConstants.MAX_FOOD`.
pub const MAX_FOOD: i32 = 20;
/// `FoodConstants.START_SATURATION`.
pub const START_SATURATION: f32 = 5.0;
/// `FoodConstants.EXHAUSTION_DROP`.
pub const EXHAUSTION_DROP: f32 = 4.0;
/// `FoodConstants.MAX_EXHAUSTION`.
pub const MAX_EXHAUSTION: f32 = 40.0;

/// `FoodData`.
#[derive(Debug, Clone, PartialEq)]
pub struct FoodData {
    /// `foodLevel`.
    pub food_level: i32,
    /// `saturationLevel`.
    pub saturation: f32,
    /// `exhaustionLevel`.
    pub exhaustion: f32,
    /// `tickTimer`.
    pub tick_timer: i32,
    raw: RawKeys,
}

impl Default for FoodData {
    fn default() -> Self {
        Self {
            food_level: MAX_FOOD,
            saturation: START_SATURATION,
            exhaustion: 0.0,
            tick_timer: 0,
            raw: RawKeys::default(),
        }
    }
}

impl FoodData {
    /// `addExhaustion` (through Paper's `causeFoodExhaustion`).
    pub fn add_exhaustion(&mut self, amount: f32) {
        let _ = amount;
    }

    /// `eat(nutrition, saturation)`.
    pub fn eat(&mut self, nutrition: i32, saturation: f32) {
        let _ = (nutrition, saturation);
    }

    /// Reads the keys (stub: kept as loaded).
    pub fn from_nbt(nbt: &Compound) -> Self {
        Self {
            raw: RawKeys::read(nbt, &KEYS),
            ..Self::default()
        }
    }

    /// Writes the keys (stub: as loaded).
    pub fn write_nbt(&self, out: &mut Compound) {
        self.raw.write(out);
    }
}
