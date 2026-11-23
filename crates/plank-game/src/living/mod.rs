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
use plank_types::{GameMode, TextComponent, Vec3};

pub use state::LivingState;

use crate::entity::EntityRef;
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

    /// The `minecraft:entity_type` key of the living entity (the fire-immunity and entity-type
    /// tag gates).
    fn entity_type(&self) -> &'static str {
        "minecraft:player"
    }
    /// Whether the living entity is a player (`ServerPlayer`'s gates, sounds and packets).
    fn is_player(&self) -> bool {
        true
    }
    /// Feet position (the knockback direction).
    fn position(&self) -> Vec3 {
        Vec3::ZERO
    }
    /// Yaw (`hurt_animation`).
    fn yaw(&self) -> f32 {
        0.0
    }
    /// The motion (`getDeltaMovement`).
    fn motion(&self) -> Vec3 {
        Vec3::ZERO
    }
    /// Sets the motion (knockback).
    fn set_motion(&mut self, motion: Vec3) {
        let _ = motion;
    }
    /// On the ground (the knockback's vertical cap).
    fn on_ground(&self) -> bool {
        true
    }
    /// In water (the `water` fall location).
    fn in_water(&self) -> bool {
        false
    }
    /// The permanent `Invulnerable` flag.
    fn invulnerable(&self) -> bool {
        false
    }
    /// `hasClientLoaded` (players: the join and respawn windows refuse every hurt).
    fn client_loaded(&self) -> bool {
        true
    }
    /// Replaces the stack in `slot` (armor durability, the totem): the holder's equipment
    /// detection syncs the change.
    fn set_equipment(&mut self, slot: EquipmentSlot, stack: ItemStack) {
        let _ = (slot, stack);
    }
    /// What the pipeline reads about an entity behind a damage source. The default reads
    /// players from [`BlockWorld::players`] and stored entities from the entity store, without
    /// names or held items.
    fn source_entity(&mut self, entity: EntityRef) -> Option<SourceEntity> {
        default_source_entity(self.world(), entity)
    }
}

/// An entity behind a damage source, as the pipeline reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceEntity {
    /// Feet position.
    pub position: Vec3,
    /// A living entity (difficulty scaling, combat entry, kill credit).
    pub living: bool,
    /// A player (pvp, kill credit).
    pub player: bool,
    /// A creative player (`DamageSource.isCreativePlayer`).
    pub creative: bool,
    /// The display name (death messages).
    pub name: TextComponent,
    /// The display name of the main-hand item when it has a custom name (the `.item` death
    /// messages); `None` otherwise or for non-living entities.
    pub held_item_name: Option<TextComponent>,
    /// The weapon (`getWeaponItem`: a player's main hand), for Breach.
    pub weapon: ItemStack,
}

/// [`LivingCtx::source_entity`]'s default.
fn default_source_entity(world: &mut dyn BlockWorld, entity: EntityRef) -> Option<SourceEntity> {
    match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| SourceEntity {
                position: player.feet,
                living: true,
                player: true,
                creative: player.game_mode == GameMode::Creative,
                name: TextComponent::text(""),
                held_item_name: None,
                weapon: ItemStack::EMPTY,
            }),
        EntityRef::Stored(id) => world.context_ref().entities.get(id).map(|stored| {
            let living = u16::try_from(stored.base.type_id)
                .ok()
                .and_then(plank_data::entities::entity_type)
                .is_some_and(plank_data::entities::EntityType::is_living);
            SourceEntity {
                position: stored.base.pos,
                living,
                player: false,
                creative: false,
                name: TextComponent::text(""),
                held_item_name: None,
                weapon: ItemStack::EMPTY,
            }
        }),
    }
}

/// One side effect of the living rules, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum LivingEvent {
    /// Health, absorption or food changed (the player's `set_health` and synched data). The
    /// pipeline raises it on every `setHealth` call, also when the value stays (Paper's lone
    /// `max_health` snapshot, D33), before the hurt's `damage_event`.
    HealthChanged,
    /// The entity entered combat (`onEnterCombat`: `player_combat_enter` to a player), before
    /// the first hurt's health change.
    CombatEnter,
    /// The entity left combat (`onLeaveCombat`: `player_combat_end` with the duration).
    CombatEnd {
        /// The combat's duration in ticks.
        duration: i32,
    },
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
        /// Paper's `silentDeath`: the killing hurt was a partial one inside the damage
        /// cooldown, so the death sound is not played.
        silent: bool,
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
    /// Paper's immediate `set_health` after a food change (`FoodLevelChangeEvent`: a food
    /// decrement from exhaustion, also at food 0, and every `FoodData.eat`), sent at once with
    /// the current values; the tick's own check still follows (D28, D30).
    HealthSync,
    /// A sound at the entity in `source`, heard by everyone in range, the entity included
    /// (the consume sound of food, neutral, D30).
    SourcedSound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// Category.
        source: crate::world::events::SoundSource,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
    },
    /// `entity_event` to the player itself only (9: the item use finished, D30).
    OwnEntityEvent(i8),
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
