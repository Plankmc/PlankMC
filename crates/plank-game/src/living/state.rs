//! The living state (M10 design D22, DM §5): health, absorption, the damage cooldown, hurt and
//! death times, the last damage source, kill credit, the combat tracker, attributes, effects,
//! food, item use, cooldowns, experience and the arrow count.
//!
//! The player's file stops owning the keys of D22 once PL (W2) moves them here; until each
//! owner fills its codec, the stub codecs keep the keys as loaded ([`super::RawKeys`]).

use plank_nbt::Compound;

use super::RawKeys;
use super::combat_tracker::CombatTracker;
use super::damage::DamageSource;
use super::effects::Effects;
use super::experience::Experience;
use super::food::FoodData;
use super::respawn::RespawnData;
use crate::attribute::map::AttributeMap;
use crate::inventory::cooldowns::ItemCooldowns;
use crate::inventory::use_state::UseState;

/// The keys of the living state itself (the components own the others).
pub const OWN_KEYS: [&str; 9] = [
    "Health",
    "HurtTime",
    "DeathTime",
    "AbsorptionAmount",
    "Fire",
    "Air",
    "TicksFrozen",
    "fall_distance",
    "invulnerable_time",
];

/// `LivingEntity`'s state (and `Player`'s parts of it); see the module documentation.
#[derive(Debug, Clone, PartialEq)]
pub struct LivingState {
    /// `health` (synched index 9).
    pub health: f32,
    /// `absorptionAmount` (synched index 17 on players).
    pub absorption: f32,
    /// `invulnerableTime` in 26.3's name: 20 after a full hit, the half window is `> 10`.
    pub damage_cooldown: i32,
    /// `lastHurt`: the amount of the last hit inside the cooldown.
    pub last_hurt: f32,
    /// `hurtTime`.
    pub hurt_time: i32,
    /// `deathTime`.
    pub death_time: i32,
    /// `dead`.
    pub dead: bool,
    /// The last damage source and its game time (`lastDamageSource`, `lastDamageStamp`).
    pub last_damage: Option<(DamageSource, i64)>,
    /// Kill credit: the player (entity id) who hurt this entity and the time (100 ticks).
    pub kill_credit: Option<(i32, i64)>,
    /// `combatTracker`.
    pub combat: CombatTracker,
    /// The attribute map (D21).
    pub attributes: AttributeMap,
    /// Active effects (D27).
    pub effects: Effects,
    /// Food (players, D28).
    pub food: FoodData,
    /// The item in use (D29).
    pub use_state: UseState,
    /// Item cooldowns (players, D29).
    pub cooldowns: ItemCooldowns,
    /// Experience (players, D15).
    pub experience: Experience,
    /// Respawn data and the last death location (players, D32).
    pub respawn: RespawnData,
    /// Arrows stuck in the entity (synched; M10b).
    pub arrow_count: i32,
    /// The stub codec of [`OWN_KEYS`].
    raw: RawKeys,
}

impl LivingState {
    /// A fresh player (`Player`'s defaults: 20 health, nothing else).
    pub fn new_player() -> Self {
        Self {
            health: 20.0,
            absorption: 0.0,
            damage_cooldown: 0,
            last_hurt: 0.0,
            hurt_time: 0,
            death_time: 0,
            dead: false,
            last_damage: None,
            kill_credit: None,
            combat: CombatTracker::default(),
            attributes: AttributeMap::for_player(),
            effects: Effects::default(),
            food: FoodData::default(),
            use_state: UseState::default(),
            cooldowns: ItemCooldowns::default(),
            experience: Experience::default(),
            respawn: RespawnData::default(),
            arrow_count: 0,
            raw: RawKeys::default(),
        }
    }

    /// Reads a player's saved state (stub: every owned key is kept as loaded).
    pub fn from_nbt(nbt: &Compound) -> Self {
        Self {
            attributes: AttributeMap::from_nbt(nbt),
            effects: Effects::from_nbt(nbt),
            food: FoodData::from_nbt(nbt),
            experience: Experience::from_nbt(nbt),
            respawn: RespawnData::from_nbt(nbt),
            raw: RawKeys::read(nbt, &OWN_KEYS),
            ..Self::new_player()
        }
    }

    /// Writes the owned keys into a player's save (stub: as loaded).
    pub fn write_nbt(&self, out: &mut Compound) {
        self.raw.write(out);
        self.attributes.write_nbt(out);
        self.effects.write_nbt(out);
        self.food.write_nbt(out);
        self.experience.write_nbt(out);
        self.respawn.write_nbt(out);
    }

    /// `isDeadOrDying`.
    pub fn is_dead_or_dying(&self) -> bool {
        self.health <= 0.0
    }
}

impl Default for LivingState {
    fn default() -> Self {
        Self::new_player()
    }
}
