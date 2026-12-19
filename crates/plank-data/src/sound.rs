//! Block sound types from Plank's data probe (ADR 0013): the five sound events (break, step,
//! place, hit, fall) with their volume and pitch. Each block state names one sound type
//! ([`crate::physics::StatePhysics::sound`]).
//!
//! A sound event id of [`NO_SOUND`] means the sound set has no such event (26.4's block sound
//! sets have optional events; 26.3 always has one).

/// The sound event id of an event a sound set does not have.
pub const NO_SOUND: u32 = u32::MAX;

/// A block sound type (`SoundType`).
///
/// The five event ids are crate-private: outside this crate they are read through the
/// optional accessors ([`SoundType::step_event`] and its siblings), so [`NO_SOUND`] cannot
/// reach a packet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundType {
    /// Lowercase name of the vanilla constant, e.g. `wood`.
    pub name: &'static str,
    /// Volume.
    pub volume: f32,
    /// Pitch.
    pub pitch: f32,
    /// `minecraft:sound_event` registry id played when the block breaks.
    pub(crate) break_sound: u32,
    /// Sound event of a step on the block.
    pub(crate) step_sound: u32,
    /// Sound event of placing the block.
    pub(crate) place_sound: u32,
    /// Sound event while the block is being mined.
    pub(crate) hit_sound: u32,
    /// Sound event of a fall onto the block.
    pub(crate) fall_sound: u32,
}

impl SoundType {
    /// `sound`, unless the sound set has no such event ([`NO_SOUND`]) or the running version
    /// has no such `minecraft:sound_event` entry: the ids are the canonical ones, and a 26.3
    /// session's registry is its own ([`crate::registry::entry_in_version`]), so an event it
    /// lacks would be dropped at the version boundary anyway.
    fn event(sound: u32) -> Option<u32> {
        if sound == NO_SOUND {
            return None;
        }
        crate::registry::entry_in_version("minecraft:sound_event", sound).then_some(sound)
    }

    /// The break sound event, if the sound set has one.
    pub fn break_event(&self) -> Option<u32> {
        Self::event(self.break_sound)
    }

    /// The step sound event, if the sound set has one.
    pub fn step_event(&self) -> Option<u32> {
        Self::event(self.step_sound)
    }

    /// The place sound event, if the sound set has one.
    pub fn place_event(&self) -> Option<u32> {
        Self::event(self.place_sound)
    }

    /// The hit sound event, if the sound set has one.
    pub fn hit_event(&self) -> Option<u32> {
        Self::event(self.hit_sound)
    }

    /// The fall sound event, if the sound set has one.
    pub fn fall_event(&self) -> Option<u32> {
        Self::event(self.fall_sound)
    }
}

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/sound_types.rs"]
mod generated;

pub use generated::SOUND_TYPES;

/// The sound type named `name` (e.g. `stone`).
pub fn by_name(name: &str) -> Option<&'static SoundType> {
    SOUND_TYPES.iter().find(|s| s.name == name)
}

/// The sound type of block state `state`.
pub fn of_state(state: u16) -> Option<&'static SoundType> {
    crate::physics::state(state).map(crate::physics::StatePhysics::sound_type)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::default_state;
    use crate::registry::static_registry;

    fn event(id: u32) -> &'static str {
        static_registry("minecraft:sound_event")
            .unwrap()
            .entry(id)
            .unwrap()
    }

    #[test]
    fn stone_and_wood() {
        let stone = of_state(default_state("minecraft:stone").unwrap()).unwrap();
        assert_eq!(stone.name, "stone");
        assert_eq!(event(stone.break_sound), "minecraft:block.stone.break");
        assert_eq!(event(stone.place_sound), "minecraft:block.stone.place");
        assert!((stone.volume - 1.0).abs() < f32::EPSILON);
        let planks = of_state(default_state("minecraft:oak_planks").unwrap()).unwrap();
        assert_eq!(planks.name, "wood");
        assert_eq!(event(planks.step_sound), "minecraft:block.wood.step");
    }

    #[test]
    fn every_state_has_a_sound_type() {
        assert!(SOUND_TYPES.len() >= 131);
        for state in 0..u16::try_from(crate::blocks::STATE_COUNT).unwrap() {
            assert!(of_state(state).is_some());
        }
        assert!(by_name("glass").is_some());
    }

    /// Both versions, every block state: an event that exists is a real
    /// `minecraft:sound_event` entry the running version can send, and an event that does not
    /// is `None`, never the `NO_SOUND` sentinel (nor an entry the version lacks).
    #[test]
    fn every_block_sound_event_resolves_in_both_versions() {
        for version in crate::game_version::ALL {
            crate::game_data::with_version(version, || {
                let registry = static_registry("minecraft:sound_event").unwrap();
                assert!(
                    registry.entry(NO_SOUND).is_none(),
                    "{version:?}: the sentinel is not an entry"
                );
                for state in 0..u16::try_from(crate::blocks::STATE_COUNT).unwrap() {
                    let sound = of_state(state).unwrap();
                    for (what, raw, event) in [
                        ("break", sound.break_sound, sound.break_event()),
                        ("step", sound.step_sound, sound.step_event()),
                        ("place", sound.place_sound, sound.place_event()),
                        ("hit", sound.hit_sound, sound.hit_event()),
                        ("fall", sound.fall_sound, sound.fall_event()),
                    ] {
                        match event {
                            Some(id) => {
                                assert_eq!(raw, id, "{version:?} state {state}: {what}");
                                assert!(
                                    registry.entry(id).is_some(),
                                    "{version:?} state {state}: {what} {id} is no registry entry"
                                );
                                assert!(
                                    crate::registry::entry_in_version("minecraft:sound_event", id),
                                    "{version:?} state {state}: {what} {id} ({}) is not in this version",
                                    registry.entry(id).unwrap()
                                );
                            }
                            None => assert!(
                                raw == NO_SOUND
                                    || !crate::registry::entry_in_version(
                                        "minecraft:sound_event",
                                        raw
                                    ),
                                "{version:?} state {state}: {what} {raw} exists but reads None"
                            ),
                        }
                    }
                }
            });
        }
    }
}
