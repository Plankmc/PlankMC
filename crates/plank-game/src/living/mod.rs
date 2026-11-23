//! Living entities (M10 design D21–D33): the living state ([`state::LivingState`]), the damage
//! pipeline ([`damage`]), knockback, the combat tracker and death messages, the living tick
//! ([`tick`]), status effects ([`effects`]), food ([`food`]), experience ([`experience`]) and
//! respawn data ([`respawn`]).
//!
//! The pipeline is pure domain over a [`LivingCtx`] port (equipment, abilities, the world
//! for the rules, the difficulty, the entity random and block reads) and writes a
//! [`LivingEvents`] outbox. The application owns the players' [`state::LivingState`] (M11's
//! mobs keep theirs in the entity store).
//!
//! W0: the types and the entry points exist with stub bodies; each owner of the M10 design
//! §3 fills its module. The stub codecs keep their keys as loaded ([`RawKeys`]) so a player
//! file round-trips until each owner writes its real codec.

pub mod combat_tracker;
pub mod damage;
pub mod death_message;
pub mod effects;
pub mod experience;
pub mod food;
pub mod knockback;
pub mod respawn;
pub mod state;
pub mod tick;

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};

pub use state::LivingState;

use crate::world::BlockWorld;

/// A player's abilities as the pipeline reads them (`Abilities`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent abilities"
)]
pub struct Abilities {
    /// `invulnerable` (creative and spectator).
    pub invulnerable: bool,
    /// `flying`.
    pub flying: bool,
    /// `mayfly`.
    pub may_fly: bool,
    /// `instabuild` (creative).
    pub instabuild: bool,
}

/// What the living rules read and use around the entity (D22): the port the application
/// implements for a player (and M11 for mobs).
pub trait LivingCtx {
    /// The entity id of the living entity.
    fn entity_id(&self) -> i32;
    /// The level: its rules, environment (difficulty), entity random, block reads and the
    /// entity outbox.
    fn world(&mut self) -> &mut dyn BlockWorld;
    /// The stack in `slot`.
    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack;
    /// The abilities (players; `Abilities::default()` otherwise).
    fn abilities(&self) -> Abilities;
    /// The outbox of the living rules.
    fn events(&mut self) -> &mut LivingEvents;
}

/// One side effect of the living rules, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum LivingEvent {
    /// Health, absorption or food changed (the player's `set_health` and synched data).
    HealthChanged,
    /// `damage_event` to the trackers (and self) after full damage.
    DamageEvent {
        /// The source.
        source: damage::DamageSource,
    },
    /// `hurt_animation` to the player, with the hurt direction's yaw.
    HurtAnimation {
        /// The yaw.
        yaw: f32,
    },
    /// `entity_event` for the entity (2 hurt, 3 death, 35 totem, 67 drowning, ...).
    EntityEvent(i8),
    /// A sound at the entity (hurt, death, eating, burp, level-up, ...).
    Sound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
        /// The entity itself does not hear it (the hurt sound for players).
        exclude_self: bool,
    },
    /// The entity died from `source` (death handling follows, D31).
    Died {
        /// The killing source.
        source: damage::DamageSource,
    },
    /// An effect was added or updated (`update_mob_effect`).
    EffectUpdated {
        /// `minecraft:mob_effect` registry id.
        effect: u32,
    },
    /// An effect was removed (`remove_mob_effect`).
    EffectRemoved {
        /// `minecraft:mob_effect` registry id.
        effect: u32,
    },
    /// The motion changed and must be synced (`hurtMarked`).
    MotionChanged,
}

/// The outbox of the living rules.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LivingEvents {
    events: Vec<LivingEvent>,
}

impl LivingEvents {
    /// An empty outbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an event.
    pub fn push(&mut self, event: LivingEvent) {
        self.events.push(event);
    }

    /// The events not taken yet, in order.
    pub fn events(&self) -> &[LivingEvent] {
        &self.events
    }

    /// Removes and returns every event, in order.
    pub fn take(&mut self) -> Vec<LivingEvent> {
        std::mem::take(&mut self.events)
    }
}

/// The W0 stub codec: a component's own keys exactly as loaded, written back unchanged.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawKeys(Vec<(String, Tag)>);

impl RawKeys {
    /// The values of `keys` present in `nbt`, in `keys` order.
    pub fn read(nbt: &Compound, keys: &[&str]) -> Self {
        Self(
            keys.iter()
                .filter_map(|key| nbt.get(key).map(|tag| ((*key).to_owned(), tag.clone())))
                .collect(),
        )
    }

    /// Writes the kept values into `out`.
    pub fn write(&self, out: &mut Compound) {
        for (key, tag) in &self.0 {
            out.insert(key.clone(), tag.clone());
        }
    }

    /// Whether nothing was kept.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
