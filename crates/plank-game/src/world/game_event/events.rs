//! The game event registry (M11c2 GE): vanilla's `GameEvent` entries with their
//! notification radius, vibration frequency and tags.
//!
//! Vanilla registers 61 game events in code; the generated `minecraft:game_event`
//! registry of [`plank_data`] lists the same entries in protocol id order. [`GameEvent`]
//! wraps that id, so names come from the generated data and the table here never has to
//! repeat them. The notification radius and the vibration frequency are Java constants
//! the data generator does not export (see the GE research note), so this module carries
//! them and its tests check them against the reference behaviour.
//!
//! The tags ([`GameEvent::is_in`]) are read from the generated network tags:
//! `minecraft:vibrations`, `minecraft:ignore_vibrations_sneaking`,
//! `minecraft:warden_can_listen`, `minecraft:allay_can_listen` and
//! `minecraft:shrieker_can_listen`.

use std::fmt;

use plank_data::registry::static_registry;
use plank_types::{BlockPos, Vec3};

/// The number of built-in game events (vanilla registers 61).
pub const COUNT: u8 = 61;

/// The registry a frequency has no entry for.
pub const NO_FREQUENCY: u8 = 0;

/// A game event, by its `minecraft:game_event` registry id.
///
/// The constants follow vanilla's field names; [`GameEvent::ALL`] is in registry order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GameEvent(u8);

impl GameEvent {
    const fn new(id: u8) -> Self {
        Self(id)
    }

    /// `block_activate`.
    pub const BLOCK_ACTIVATE: Self = Self::new(0);
    /// `block_attach`.
    pub const BLOCK_ATTACH: Self = Self::new(1);
    /// `block_change`.
    pub const BLOCK_CHANGE: Self = Self::new(2);
    /// `block_close`.
    pub const BLOCK_CLOSE: Self = Self::new(3);
    /// `block_deactivate`.
    pub const BLOCK_DEACTIVATE: Self = Self::new(4);
    /// `block_destroy`.
    pub const BLOCK_DESTROY: Self = Self::new(5);
    /// `block_detach`.
    pub const BLOCK_DETACH: Self = Self::new(6);
    /// `block_open`.
    pub const BLOCK_OPEN: Self = Self::new(7);
    /// `block_place`.
    pub const BLOCK_PLACE: Self = Self::new(8);
    /// `bounce`.
    pub const BOUNCE: Self = Self::new(9);
    /// `container_close`.
    pub const CONTAINER_CLOSE: Self = Self::new(10);
    /// `container_open`.
    pub const CONTAINER_OPEN: Self = Self::new(11);
    /// `drink`.
    pub const DRINK: Self = Self::new(12);
    /// `eat`.
    pub const EAT: Self = Self::new(13);
    /// `elytra_glide`.
    pub const ELYTRA_GLIDE: Self = Self::new(14);
    /// `entity_damage`.
    pub const ENTITY_DAMAGE: Self = Self::new(15);
    /// `entity_die`.
    pub const ENTITY_DIE: Self = Self::new(16);
    /// `entity_dismount`.
    pub const ENTITY_DISMOUNT: Self = Self::new(17);
    /// `entity_interact`.
    pub const ENTITY_INTERACT: Self = Self::new(18);
    /// `entity_mount`.
    pub const ENTITY_MOUNT: Self = Self::new(19);
    /// `entity_place`.
    pub const ENTITY_PLACE: Self = Self::new(20);
    /// `entity_action`.
    pub const ENTITY_ACTION: Self = Self::new(21);
    /// `equip`.
    pub const EQUIP: Self = Self::new(22);
    /// `explode`.
    pub const EXPLODE: Self = Self::new(23);
    /// `flap`.
    pub const FLAP: Self = Self::new(24);
    /// `fluid_pickup`.
    pub const FLUID_PICKUP: Self = Self::new(25);
    /// `fluid_place`.
    pub const FLUID_PLACE: Self = Self::new(26);
    /// `hit_ground`.
    pub const HIT_GROUND: Self = Self::new(27);
    /// `instrument_play`.
    pub const INSTRUMENT_PLAY: Self = Self::new(28);
    /// `item_interact_finish`.
    pub const ITEM_INTERACT_FINISH: Self = Self::new(29);
    /// `item_interact_start`.
    pub const ITEM_INTERACT_START: Self = Self::new(30);
    /// `jukebox_play`.
    pub const JUKEBOX_PLAY: Self = Self::new(31);
    /// `jukebox_stop_play`.
    pub const JUKEBOX_STOP_PLAY: Self = Self::new(32);
    /// `lightning_strike`.
    pub const LIGHTNING_STRIKE: Self = Self::new(33);
    /// `note_block_play`.
    pub const NOTE_BLOCK_PLAY: Self = Self::new(34);
    /// `prime_fuse`.
    pub const PRIME_FUSE: Self = Self::new(35);
    /// `projectile_land`.
    pub const PROJECTILE_LAND: Self = Self::new(36);
    /// `projectile_shoot`.
    pub const PROJECTILE_SHOOT: Self = Self::new(37);
    /// `sculk_sensor_tendrils_clicking`.
    pub const SCULK_SENSOR_TENDRILS_CLICKING: Self = Self::new(38);
    /// `shear`.
    pub const SHEAR: Self = Self::new(39);
    /// `shriek`.
    pub const SHRIEK: Self = Self::new(40);
    /// `splash`.
    pub const SPLASH: Self = Self::new(41);
    /// `step`.
    pub const STEP: Self = Self::new(42);
    /// `swim`.
    pub const SWIM: Self = Self::new(43);
    /// `teleport`.
    pub const TELEPORT: Self = Self::new(44);
    /// `unequip`.
    pub const UNEQUIP: Self = Self::new(45);
    /// `resonate_1`.
    pub const RESONATE_1: Self = Self::new(46);
    /// `resonate_2`.
    pub const RESONATE_2: Self = Self::new(47);
    /// `resonate_3`.
    pub const RESONATE_3: Self = Self::new(48);
    /// `resonate_4`.
    pub const RESONATE_4: Self = Self::new(49);
    /// `resonate_5`.
    pub const RESONATE_5: Self = Self::new(50);
    /// `resonate_6`.
    pub const RESONATE_6: Self = Self::new(51);
    /// `resonate_7`.
    pub const RESONATE_7: Self = Self::new(52);
    /// `resonate_8`.
    pub const RESONATE_8: Self = Self::new(53);
    /// `resonate_9`.
    pub const RESONATE_9: Self = Self::new(54);
    /// `resonate_10`.
    pub const RESONATE_10: Self = Self::new(55);
    /// `resonate_11`.
    pub const RESONATE_11: Self = Self::new(56);
    /// `resonate_12`.
    pub const RESONATE_12: Self = Self::new(57);
    /// `resonate_13`.
    pub const RESONATE_13: Self = Self::new(58);
    /// `resonate_14`.
    pub const RESONATE_14: Self = Self::new(59);
    /// `resonate_15`.
    pub const RESONATE_15: Self = Self::new(60);

    /// Every event, in registry id order.
    pub const ALL: [Self; COUNT as usize] = [
        Self::BLOCK_ACTIVATE,
        Self::BLOCK_ATTACH,
        Self::BLOCK_CHANGE,
        Self::BLOCK_CLOSE,
        Self::BLOCK_DEACTIVATE,
        Self::BLOCK_DESTROY,
        Self::BLOCK_DETACH,
        Self::BLOCK_OPEN,
        Self::BLOCK_PLACE,
        Self::BOUNCE,
        Self::CONTAINER_CLOSE,
        Self::CONTAINER_OPEN,
        Self::DRINK,
        Self::EAT,
        Self::ELYTRA_GLIDE,
        Self::ENTITY_DAMAGE,
        Self::ENTITY_DIE,
        Self::ENTITY_DISMOUNT,
        Self::ENTITY_INTERACT,
        Self::ENTITY_MOUNT,
        Self::ENTITY_PLACE,
        Self::ENTITY_ACTION,
        Self::EQUIP,
        Self::EXPLODE,
        Self::FLAP,
        Self::FLUID_PICKUP,
        Self::FLUID_PLACE,
        Self::HIT_GROUND,
        Self::INSTRUMENT_PLAY,
        Self::ITEM_INTERACT_FINISH,
        Self::ITEM_INTERACT_START,
        Self::JUKEBOX_PLAY,
        Self::JUKEBOX_STOP_PLAY,
        Self::LIGHTNING_STRIKE,
        Self::NOTE_BLOCK_PLAY,
        Self::PRIME_FUSE,
        Self::PROJECTILE_LAND,
        Self::PROJECTILE_SHOOT,
        Self::SCULK_SENSOR_TENDRILS_CLICKING,
        Self::SHEAR,
        Self::SHRIEK,
        Self::SPLASH,
        Self::STEP,
        Self::SWIM,
        Self::TELEPORT,
        Self::UNEQUIP,
        Self::RESONATE_1,
        Self::RESONATE_2,
        Self::RESONATE_3,
        Self::RESONATE_4,
        Self::RESONATE_5,
        Self::RESONATE_6,
        Self::RESONATE_7,
        Self::RESONATE_8,
        Self::RESONATE_9,
        Self::RESONATE_10,
        Self::RESONATE_11,
        Self::RESONATE_12,
        Self::RESONATE_13,
        Self::RESONATE_14,
        Self::RESONATE_15,
    ];

    /// The movement events (`Entity.move`, `aiStep`, `travel`, `updateFallFlying`): the ones
    /// this list must keep emitted (the emission audit).
    pub const MOVEMENT_EVENTS: [Self; 7] = [
        Self::BOUNCE,
        Self::ELYTRA_GLIDE,
        Self::FLAP,
        Self::HIT_GROUND,
        Self::SPLASH,
        Self::STEP,
        Self::SWIM,
    ];

    /// The event with registry id `id`, `None` outside the registry.
    pub const fn from_id(id: u8) -> Option<Self> {
        if id < COUNT { Some(Self(id)) } else { None }
    }

    /// The event named `name` (`minecraft:step` or `step`), `None` when unknown.
    pub fn from_name(name: &str) -> Option<Self> {
        let registry = static_registry("minecraft:game_event")?;
        let full = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        let id = u8::try_from(registry.id_of(&full)?).ok()?;
        Self::from_id(id)
    }

    /// The registry id (its protocol id).
    pub const fn id(self) -> u8 {
        self.0
    }

    /// The registry name, e.g. `minecraft:step`.
    pub fn name(self) -> &'static str {
        static_registry("minecraft:game_event")
            .and_then(|registry| registry.entry(u32::from(self.0)))
            .unwrap_or("minecraft:unknown")
    }

    /// `GameEvent.notificationRadius`: how far listeners hear it, in blocks.
    pub const fn radius(self) -> i32 {
        match self {
            Self::JUKEBOX_PLAY | Self::JUKEBOX_STOP_PLAY => 10,
            Self::SHRIEK => 32,
            _ => 16,
        }
    }

    /// The vibration frequency (1..15), [`NO_FREQUENCY`] for events that vibrations ignore.
    ///
    /// This is vanilla's `VibrationSystem.VIBRATION_FREQUENCY_FOR_EVENT` map.
    pub const fn frequency(self) -> u8 {
        // The resonance events (resonate_1..15) map to their own number.
        if self.0 >= Self::RESONATE_1.0 && self.0 <= Self::RESONATE_15.0 {
            return self.0 - Self::RESONATE_1.0 + 1;
        }
        match self {
            Self::STEP | Self::SWIM | Self::FLAP => 1,
            Self::PROJECTILE_LAND | Self::HIT_GROUND | Self::SPLASH | Self::BOUNCE => 2,
            Self::ITEM_INTERACT_FINISH | Self::PROJECTILE_SHOOT | Self::INSTRUMENT_PLAY => 3,
            Self::ENTITY_ACTION | Self::ELYTRA_GLIDE | Self::UNEQUIP => 4,
            Self::ENTITY_DISMOUNT | Self::EQUIP => 5,
            Self::ENTITY_INTERACT | Self::SHEAR | Self::ENTITY_MOUNT => 6,
            Self::ENTITY_DAMAGE => 7,
            Self::DRINK | Self::EAT => 8,
            Self::CONTAINER_CLOSE
            | Self::BLOCK_CLOSE
            | Self::BLOCK_DEACTIVATE
            | Self::BLOCK_DETACH => 9,
            Self::CONTAINER_OPEN
            | Self::BLOCK_OPEN
            | Self::BLOCK_ACTIVATE
            | Self::BLOCK_ATTACH
            | Self::PRIME_FUSE
            | Self::NOTE_BLOCK_PLAY => 10,
            Self::BLOCK_CHANGE => 11,
            Self::BLOCK_DESTROY | Self::FLUID_PICKUP => 12,
            Self::BLOCK_PLACE | Self::FLUID_PLACE => 13,
            Self::ENTITY_PLACE | Self::LIGHTNING_STRIKE | Self::TELEPORT => 14,
            Self::ENTITY_DIE | Self::EXPLODE => 15,
            _ => NO_FREQUENCY,
        }
    }

    /// Whether the event is in the `minecraft:game_event` tag `tag` (full name).
    pub fn is_in(self, tag: &str) -> bool {
        plank_data::tags::registry_tag("minecraft:game_event", tag)
            .is_some_and(|tag| tag.contains(u32::from(self.0)))
    }

    /// `#minecraft:vibrations`: what a vibration listener hears by default.
    pub fn is_vibration(self) -> bool {
        self.is_in("minecraft:vibrations")
    }

    /// `#minecraft:ignore_vibrations_sneaking`: ignored while the source sneaks.
    pub fn ignored_when_sneaking(self) -> bool {
        self.is_in("minecraft:ignore_vibrations_sneaking")
    }

    /// `#minecraft:warden_can_listen`.
    pub fn warden_can_listen(self) -> bool {
        self.is_in("minecraft:warden_can_listen")
    }

    /// `#minecraft:allay_can_listen`.
    pub fn allay_can_listen(self) -> bool {
        self.is_in("minecraft:allay_can_listen")
    }

    /// `#minecraft:shrieker_can_listen`.
    pub fn shrieker_can_listen(self) -> bool {
        self.is_in("minecraft:shrieker_can_listen")
    }

    /// The resonance event of vibration `frequency` (`resonate_1`..`resonate_15`), `None`
    /// outside 1..=15 (`VibrationSystem.getResonanceEventByFrequency`).
    pub const fn resonance_for_frequency(frequency: u8) -> Option<Self> {
        if frequency == 0 || frequency > 15 {
            return None;
        }
        Some(Self(frequency + 45))
    }
}

impl Default for GameEvent {
    /// The registry's default entry, `minecraft:step`.
    fn default() -> Self {
        Self::STEP
    }
}

impl fmt::Display for GameEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A game event tag a vibration user can listen to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VibrationTag {
    /// `#minecraft:vibrations` (the default).
    #[default]
    Vibrations,
    /// `#minecraft:warden_can_listen`.
    WardenCanListen,
    /// `#minecraft:shrieker_can_listen`.
    ShriekerCanListen,
    /// `#minecraft:allay_can_listen`.
    AllayCanListen,
}

impl VibrationTag {
    /// The full tag name, e.g. `minecraft:vibrations`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Vibrations => "minecraft:vibrations",
            Self::WardenCanListen => "minecraft:warden_can_listen",
            Self::ShriekerCanListen => "minecraft:shrieker_can_listen",
            Self::AllayCanListen => "minecraft:allay_can_listen",
        }
    }

    /// Whether `event` is in this tag.
    pub fn contains(self, event: GameEvent) -> bool {
        event.is_in(self.name())
    }
}

/// What a game event carries about its cause: vanilla's `GameEvent.Context`.
///
/// Vanilla's context holds the source entity and the affected block state and asks the
/// entity itself for the flags the vibration rules read (spectator, sneaking, dampens).
/// The domain's entity records do not answer all of them at one place, so the emitter
/// passes them in [`SourceFlags`] with [`GameEventContext::of`] and its builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GameEventContext {
    /// The entity that caused the event.
    pub source: Option<crate::entity::EntityRef>,
    /// The block state the event affected (`BlockState` in vanilla).
    pub affected_state: Option<u16>,
    /// The source entity's facts the vibration rules read.
    pub source_flags: SourceFlags,
}

/// The source entity facts vibration acceptance reads (`Entity` overrides in vanilla).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourceFlags {
    /// The source is a spectator: no vibration.
    pub spectator: bool,
    /// The source is sneaking (`isSteppingCarefully`).
    pub stepping_carefully: bool,
    /// The source damps vibrations (a warden, an item of a dampening tag).
    pub dampens_vibrations: bool,
}

impl GameEventContext {
    /// The context of an entity source, with no flags set.
    ///
    /// Emitters that know the entity's flags chain [`GameEventContext::with_flags`].
    pub const fn of(entity: crate::entity::EntityRef) -> Self {
        Self {
            source: Some(entity),
            affected_state: None,
            source_flags: SourceFlags {
                spectator: false,
                stepping_carefully: false,
                dampens_vibrations: false,
            },
        }
    }

    /// The context of an affected block state.
    pub const fn of_state(state: u16) -> Self {
        Self {
            source: None,
            affected_state: Some(state),
            source_flags: SourceFlags {
                spectator: false,
                stepping_carefully: false,
                dampens_vibrations: false,
            },
        }
    }

    /// The context of an entity source that affected `state`.
    pub const fn of_entity_and_state(entity: crate::entity::EntityRef, state: u16) -> Self {
        Self {
            source: Some(entity),
            affected_state: Some(state),
            source_flags: SourceFlags {
                spectator: false,
                stepping_carefully: false,
                dampens_vibrations: false,
            },
        }
    }

    /// This context with `flags` instead of its default source facts.
    #[must_use]
    pub const fn with_flags(mut self, flags: SourceFlags) -> Self {
        self.source_flags = flags;
        self
    }

    /// This context with `state` as the affected block state.
    #[must_use]
    pub const fn with_state(mut self, state: u16) -> Self {
        self.affected_state = Some(state);
        self
    }
}

/// The centre of the block at `pos` (`Vec3.atCenterOf`), the origin of a block's game event.
pub fn block_center(pos: BlockPos) -> Vec3 {
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_event_matches_the_generated_registry() {
        let registry = static_registry("minecraft:game_event").unwrap();
        assert_eq!(registry.len(), usize::from(COUNT));
        for (index, event) in GameEvent::ALL.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation, reason = "61 entries")]
            let id = index as u8;
            assert_eq!(event.id(), id);
            assert_eq!(Some(*event), GameEvent::from_id(id));
            assert_eq!(event.name(), registry.entry(u32::from(id)).unwrap());
            assert_eq!(GameEvent::from_name(event.name()), Some(*event));
            let short = event.name().strip_prefix("minecraft:").unwrap();
            assert_eq!(GameEvent::from_name(short), Some(*event));
        }
        assert_eq!(GameEvent::from_id(COUNT), None);
        assert_eq!(GameEvent::from_name("minecraft:not_an_event"), None);
    }

    #[test]
    fn the_default_is_the_registry_default() {
        assert_eq!(GameEvent::default(), GameEvent::STEP);
        assert_eq!(GameEvent::default().name(), "minecraft:step");
    }

    #[test]
    fn radii_are_the_vanilla_constants() {
        assert_eq!(GameEvent::STEP.radius(), 16);
        assert_eq!(GameEvent::SHRIEK.radius(), 32);
        assert_eq!(GameEvent::JUKEBOX_PLAY.radius(), 10);
        assert_eq!(GameEvent::JUKEBOX_STOP_PLAY.radius(), 10);
        for event in GameEvent::ALL {
            assert!(matches!(event.radius(), 10 | 16 | 32));
        }
    }

    #[test]
    fn frequencies_are_the_vanilla_map() {
        assert_eq!(GameEvent::STEP.frequency(), 1);
        assert_eq!(GameEvent::SWIM.frequency(), 1);
        assert_eq!(GameEvent::FLAP.frequency(), 1);
        assert_eq!(GameEvent::HIT_GROUND.frequency(), 2);
        assert_eq!(GameEvent::PROJECTILE_SHOOT.frequency(), 3);
        assert_eq!(GameEvent::ELYTRA_GLIDE.frequency(), 4);
        assert_eq!(GameEvent::EQUIP.frequency(), 5);
        assert_eq!(GameEvent::SHEAR.frequency(), 6);
        assert_eq!(GameEvent::ENTITY_DAMAGE.frequency(), 7);
        assert_eq!(GameEvent::EAT.frequency(), 8);
        assert_eq!(GameEvent::BLOCK_CLOSE.frequency(), 9);
        assert_eq!(GameEvent::NOTE_BLOCK_PLAY.frequency(), 10);
        assert_eq!(GameEvent::BLOCK_CHANGE.frequency(), 11);
        assert_eq!(GameEvent::FLUID_PICKUP.frequency(), 12);
        assert_eq!(GameEvent::BLOCK_PLACE.frequency(), 13);
        assert_eq!(GameEvent::TELEPORT.frequency(), 14);
        assert_eq!(GameEvent::EXPLODE.frequency(), 15);
        for (index, event) in [
            GameEvent::RESONATE_1,
            GameEvent::RESONATE_2,
            GameEvent::RESONATE_3,
            GameEvent::RESONATE_4,
            GameEvent::RESONATE_5,
            GameEvent::RESONATE_6,
            GameEvent::RESONATE_7,
            GameEvent::RESONATE_8,
            GameEvent::RESONATE_9,
            GameEvent::RESONATE_10,
            GameEvent::RESONATE_11,
            GameEvent::RESONATE_12,
            GameEvent::RESONATE_13,
            GameEvent::RESONATE_14,
            GameEvent::RESONATE_15,
        ]
        .iter()
        .enumerate()
        {
            #[allow(clippy::cast_possible_truncation, reason = "15 entries")]
            let expected = index as u8 + 1;
            assert_eq!(event.frequency(), expected);
        }
        // Events the map has no entry for.
        for event in [
            GameEvent::ITEM_INTERACT_START,
            GameEvent::JUKEBOX_PLAY,
            GameEvent::JUKEBOX_STOP_PLAY,
            GameEvent::SCULK_SENSOR_TENDRILS_CLICKING,
            GameEvent::SHRIEK,
        ] {
            assert_eq!(event.frequency(), NO_FREQUENCY);
        }
        for event in GameEvent::ALL {
            assert!(event.frequency() <= 15);
        }
    }

    #[test]
    fn tags_come_from_the_generated_data() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert!(GameEvent::STEP.is_vibration());
        assert!(!GameEvent::SHRIEK.is_vibration());
        assert!(!GameEvent::JUKEBOX_PLAY.is_vibration());
        assert!(!GameEvent::SCULK_SENSOR_TENDRILS_CLICKING.is_vibration());

        assert!(GameEvent::STEP.ignored_when_sneaking());
        assert!(GameEvent::PROJECTILE_SHOOT.ignored_when_sneaking());
        assert!(!GameEvent::EXPLODE.ignored_when_sneaking());

        assert!(GameEvent::SHRIEK.warden_can_listen());
        assert!(GameEvent::SCULK_SENSOR_TENDRILS_CLICKING.warden_can_listen());
        assert!(GameEvent::STEP.warden_can_listen());
        assert!(!GameEvent::SHRIEK.shrieker_can_listen());
        assert!(GameEvent::SCULK_SENSOR_TENDRILS_CLICKING.shrieker_can_listen());
        assert!(GameEvent::NOTE_BLOCK_PLAY.allay_can_listen());
        assert!(!GameEvent::JUKEBOX_PLAY.allay_can_listen());

        // The vibration tag has exactly the events of the generated tag.
        let tag =
            plank_data::tags::registry_tag("minecraft:game_event", "minecraft:vibrations").unwrap();
        for event in GameEvent::ALL {
            assert_eq!(
                event.is_vibration(),
                tag.contains(u32::from(event.id())),
                "{}",
                event.name()
            );
        }
        // A tag of another registry is not a game event tag.
        assert!(!GameEvent::STEP.is_in("minecraft:leaves"));
    }

    #[test]
    fn resonance_events_follow_the_frequency() {
        assert_eq!(GameEvent::resonance_for_frequency(0), None);
        assert_eq!(GameEvent::resonance_for_frequency(16), None);
        assert_eq!(
            GameEvent::resonance_for_frequency(1),
            Some(GameEvent::RESONATE_1)
        );
        assert_eq!(
            GameEvent::resonance_for_frequency(15),
            Some(GameEvent::RESONATE_15)
        );
        for frequency in 1..=15 {
            let event = GameEvent::resonance_for_frequency(frequency).unwrap();
            assert_eq!(event.frequency(), frequency);
            assert_eq!(event.id(), frequency + 45);
        }
    }

    #[test]
    fn the_emission_audit_covers_the_full_registry() {
        // The M11c2 emission audit, extended to every 26.3 event: whether Plank emits the
        // event somewhere. The movement events are closed; the two gaps are the goat horn's
        // instrument play and the item-interact start of using an item.
        let emitted = [
            (GameEvent::BLOCK_ACTIVATE, true),
            (GameEvent::BLOCK_ATTACH, true),
            (GameEvent::BLOCK_CHANGE, true),
            (GameEvent::BLOCK_CLOSE, true),
            (GameEvent::BLOCK_DEACTIVATE, true),
            (GameEvent::BLOCK_DESTROY, true),
            (GameEvent::BLOCK_DETACH, true),
            (GameEvent::BLOCK_OPEN, true),
            (GameEvent::BLOCK_PLACE, true),
            (GameEvent::BOUNCE, true),
            (GameEvent::CONTAINER_CLOSE, true),
            (GameEvent::CONTAINER_OPEN, true),
            (GameEvent::DRINK, true),
            (GameEvent::EAT, true),
            (GameEvent::ELYTRA_GLIDE, true),
            (GameEvent::ENTITY_DAMAGE, true),
            (GameEvent::ENTITY_DIE, true),
            (GameEvent::ENTITY_DISMOUNT, true),
            (GameEvent::ENTITY_INTERACT, true),
            (GameEvent::ENTITY_MOUNT, true),
            (GameEvent::ENTITY_PLACE, true),
            (GameEvent::ENTITY_ACTION, true),
            (GameEvent::EQUIP, true),
            (GameEvent::EXPLODE, true),
            (GameEvent::FLAP, true),
            (GameEvent::FLUID_PICKUP, true),
            (GameEvent::FLUID_PLACE, true),
            (GameEvent::HIT_GROUND, true),
            (GameEvent::INSTRUMENT_PLAY, false),
            (GameEvent::ITEM_INTERACT_FINISH, true),
            (GameEvent::ITEM_INTERACT_START, false),
            (GameEvent::JUKEBOX_PLAY, true),
            (GameEvent::JUKEBOX_STOP_PLAY, true),
            (GameEvent::LIGHTNING_STRIKE, true),
            (GameEvent::NOTE_BLOCK_PLAY, true),
            (GameEvent::PRIME_FUSE, true),
            (GameEvent::PROJECTILE_LAND, true),
            (GameEvent::PROJECTILE_SHOOT, true),
            (GameEvent::SCULK_SENSOR_TENDRILS_CLICKING, true),
            (GameEvent::SHEAR, true),
            (GameEvent::SHRIEK, true),
            (GameEvent::SPLASH, true),
            (GameEvent::STEP, true),
            (GameEvent::SWIM, true),
            (GameEvent::TELEPORT, true),
            (GameEvent::UNEQUIP, true),
            (GameEvent::RESONATE_1, true),
            (GameEvent::RESONATE_2, true),
            (GameEvent::RESONATE_3, true),
            (GameEvent::RESONATE_4, true),
            (GameEvent::RESONATE_5, true),
            (GameEvent::RESONATE_6, true),
            (GameEvent::RESONATE_7, true),
            (GameEvent::RESONATE_8, true),
            (GameEvent::RESONATE_9, true),
            (GameEvent::RESONATE_10, true),
            (GameEvent::RESONATE_11, true),
            (GameEvent::RESONATE_12, true),
            (GameEvent::RESONATE_13, true),
            (GameEvent::RESONATE_14, true),
            (GameEvent::RESONATE_15, true),
        ];
        assert_eq!(emitted.len(), usize::from(COUNT));
        for (index, (event, _)) in emitted.iter().enumerate() {
            assert_eq!(
                *event,
                GameEvent::ALL[index],
                "the audit is in registry order"
            );
        }
        let mut seen: Vec<GameEvent> = emitted.iter().map(|(event, _)| *event).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), emitted.len(), "each event once");
        for event in GameEvent::MOVEMENT_EVENTS {
            assert!(
                emitted.iter().any(|(e, emitted)| *e == event && *emitted),
                "{} is a movement event and must be emitted",
                event.name()
            );
        }
    }

    #[test]
    fn vibration_tags_name_their_registry_tag() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert_eq!(VibrationTag::default(), VibrationTag::Vibrations);
        assert_eq!(VibrationTag::Vibrations.name(), "minecraft:vibrations");
        assert!(VibrationTag::WardenCanListen.contains(GameEvent::SHRIEK));
        assert!(!VibrationTag::Vibrations.contains(GameEvent::SHRIEK));
    }

    #[test]
    fn contexts_carry_source_and_state() {
        let entity = crate::entity::EntityRef::Stored(7);
        let context = GameEventContext::of(entity);
        assert_eq!(context.source, Some(entity));
        assert_eq!(context.affected_state, None);
        assert_eq!(context.source_flags, SourceFlags::default());

        let state = GameEventContext::of_state(42);
        assert_eq!(state.source, None);
        assert_eq!(state.affected_state, Some(42));

        let flags = SourceFlags {
            spectator: true,
            stepping_carefully: true,
            dampens_vibrations: true,
        };
        assert_eq!(
            GameEventContext::of(entity).with_flags(flags).source_flags,
            flags
        );
        assert_eq!(
            GameEventContext::of_entity_and_state(entity, 42).affected_state,
            Some(42)
        );
    }
}
