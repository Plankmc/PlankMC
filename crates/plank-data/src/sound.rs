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

    /// Reads one committed data file of `version`.
    fn data(version: &str, file: &str) -> serde_json::Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../data")
            .join(version)
            .join(file);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        serde_json::from_str(&text).unwrap()
    }

    /// The official sound signature of one probe kind: volume and pitch bits and the five
    /// event names, with an absent event (26.4's `""`, 26.3's empty sound) as `<empty>`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "JSON numbers are f64, the table f32"
    )]
    fn official_signature(
        sounds: &[serde_json::Value],
        physics: &serde_json::Value,
        kind: usize,
    ) -> (u32, u32, Vec<String>) {
        let fields: Vec<&str> = physics["state_fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field.as_str().unwrap())
            .collect();
        let at = fields.iter().position(|known| *known == "sound").unwrap();
        let kinds = physics["kinds"].as_array().unwrap();
        let sound = &sounds[usize::try_from(kinds[kind][at].as_u64().unwrap()).unwrap()];
        let bits = |value: &serde_json::Value| (value.as_f64().unwrap() as f32).to_bits();
        let event = |key: &str| {
            let name = sound[key].as_str().unwrap();
            if name.is_empty() || name == "minecraft:intentionally_empty" {
                "<empty>".to_owned()
            } else {
                name.to_owned()
            }
        };
        (
            bits(&sound["volume"]),
            bits(&sound["pitch"]),
            ["break", "step", "place", "hit", "fall"]
                .map(event)
                .to_vec(),
        )
    }

    /// The signature Plank reads for one state in the running version, in the same form.
    fn plank_signature(state: u16) -> (u32, u32, Vec<String>) {
        let sound = of_state(state).unwrap();
        let registry = static_registry("minecraft:sound_event").unwrap();
        let events = [
            sound.break_sound,
            sound.step_sound,
            sound.place_sound,
            sound.hit_sound,
            sound.fall_sound,
        ]
        .map(|id| {
            if id == NO_SOUND {
                "<empty>".to_owned()
            } else {
                registry.entry(id).unwrap().to_owned()
            }
        })
        .to_vec();
        (sound.volume.to_bits(), sound.pitch.to_bits(), events)
    }

    /// Every block state's sound type is its version's official one: the probe tables of
    /// `data/26.3` and `data/26.4` (the data probe run on each official release) say what a
    /// block sounds like there, and the running version must read its own. Between the two
    /// releases the audible sound (events, volume, pitch) of exactly the blocks in
    /// `audibly_different` changed (the four ice blocks took their own sound sets from
    /// glass, fire and soul fire took the fire set whose break is the extinguish sound, and
    /// the two amethyst buds swapped their break and place events); two more blocks
    /// (`amethyst_block`, `budding_amethyst`) only renamed their sound type constant
    /// (`amethyst` became `amethyst_block`, same events).
    #[test]
    #[allow(
        clippy::too_many_lines,
        clippy::cast_possible_truncation,
        clippy::type_complexity,
        reason = "one linear comparison of both probe tables; JSON numbers are f64, the table f32"
    )]
    fn every_block_sound_type_matches_the_official_one_of_its_version() {
        const AUDIBLY_DIFFERENT: [&str; 8] = [
            "minecraft:blue_ice",
            "minecraft:fire",
            "minecraft:frosted_ice",
            "minecraft:ice",
            "minecraft:large_amethyst_bud",
            "minecraft:medium_amethyst_bud",
            "minecraft:packed_ice",
            "minecraft:soul_fire",
        ];
        const RENAMED_ONLY: [&str; 2] = ["minecraft:amethyst_block", "minecraft:budding_amethyst"];

        // The official signatures per block and version, from the probe JSONs.
        let mut official: std::collections::BTreeMap<
            crate::GameVersion,
            std::collections::BTreeMap<
                String,
                (
                    std::collections::BTreeSet<(u32, u32, Vec<String>)>,
                    std::collections::BTreeSet<String>,
                ),
            >,
        > = std::collections::BTreeMap::new();
        for version in crate::game_version::ALL {
            let dir = version.family();
            let physics = data(dir, "block_physics.json");
            let sounds = data(dir, "sound_types.json");
            let sound_list = sounds.as_array().unwrap();
            let mut blocks = std::collections::BTreeMap::new();
            for block in physics["blocks"].as_array().unwrap() {
                let name = block["name"].as_str().unwrap().to_owned();
                let mut signatures = std::collections::BTreeSet::new();
                let mut names = std::collections::BTreeSet::new();
                for kind in block["states"].as_array().unwrap() {
                    let kind = usize::try_from(kind.as_u64().unwrap()).unwrap();
                    signatures.insert(official_signature(sound_list, &physics, kind));
                    let fields: Vec<&str> = physics["state_fields"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|field| field.as_str().unwrap())
                        .collect();
                    let at = fields.iter().position(|known| *known == "sound").unwrap();
                    let kinds = physics["kinds"].as_array().unwrap();
                    let sound =
                        &sound_list[usize::try_from(kinds[kind][at].as_u64().unwrap()).unwrap()];
                    names.insert(sound["name"].as_str().unwrap().to_owned());
                }
                blocks.insert(name, (signatures, names));
            }
            official.insert(version, blocks);
        }

        let mut audible: Vec<&str> = Vec::new();
        let mut renamed: Vec<&str> = Vec::new();
        for (name, (signatures_26_3, names_26_3)) in &official[&crate::GameVersion::V26_3] {
            let Some((signatures_26_4, names_26_4)) =
                official[&crate::GameVersion::V26_4].get(name)
            else {
                continue;
            };
            if signatures_26_3 != signatures_26_4 {
                audible.push(name);
            } else if names_26_3 != names_26_4 {
                renamed.push(name);
            }
        }
        assert_eq!(
            audible, AUDIBLY_DIFFERENT,
            "blocks whose sound changed in 26.4"
        );
        assert_eq!(
            renamed, RENAMED_ONLY,
            "blocks whose sound type only renamed"
        );

        // And Plank reads each version's own signatures, state by state.
        for version in crate::game_version::ALL {
            let dir = version.family();
            let physics = data(dir, "block_physics.json");
            let sound_list = data(dir, "sound_types.json");
            let sounds = sound_list.as_array().unwrap();
            let mut state_in_version = 0u32;
            for block in physics["blocks"].as_array().unwrap() {
                let name = block["name"].as_str().unwrap();
                for kind in block["states"].as_array().unwrap() {
                    let kind = usize::try_from(kind.as_u64().unwrap()).unwrap();
                    let canonical = match version {
                        crate::GameVersion::V26_3 => crate::translation::BLOCK_STATES
                            .from_26_3(state_in_version)
                            .unwrap_or_else(|| panic!("{name}: no canonical state")),
                        crate::GameVersion::V26_4 => state_in_version,
                    };
                    let expected = official_signature(sounds, &physics, kind);
                    let got = crate::game_data::with_version(version, || {
                        plank_signature(u16::try_from(canonical).unwrap())
                    });
                    assert_eq!(
                        got, expected,
                        "{version:?} {name} state {state_in_version} (canonical {canonical})"
                    );
                    state_in_version += 1;
                }
            }
            if version == crate::GameVersion::V26_4 {
                assert_eq!(
                    state_in_version,
                    crate::blocks::STATE_COUNT,
                    "the 26.4 probe lists every canonical state"
                );
            }
        }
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
