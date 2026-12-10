//! Shoulder-riding entities on a player (M11d design §3.6, SK-M): the two packed entity
//! compounds kept under `ShoulderEntityLeft` and `ShoulderEntityRight`, round-tripped
//! untouched. PR makes them live.
//!
//! The source reads each key as a compound (a missing or malformed one is empty) and writes
//! it only when it is not empty, so a parrot's saved entity data survives a load and a save
//! exactly.

use plank_nbt::Compound;

/// The left shoulder's key.
pub const LEFT_KEY: &str = "ShoulderEntityLeft";
/// The right shoulder's key.
pub const RIGHT_KEY: &str = "ShoulderEntityRight";

/// The entities riding a player's shoulders.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShoulderData {
    /// `ShoulderEntityLeft`: the packed entity on the left shoulder (empty: none).
    pub left: Compound,
    /// `ShoulderEntityRight`: the packed entity on the right shoulder.
    pub right: Compound,
}

impl ShoulderData {
    /// `readAdditionalSaveData`'s two keys: a compound, or empty when absent or of another
    /// type (the source's codec).
    pub fn load(&mut self, nbt: &Compound) {
        self.left = nbt.compound(LEFT_KEY).cloned().unwrap_or_default();
        self.right = nbt.compound(RIGHT_KEY).cloned().unwrap_or_default();
    }

    /// `addAdditionalSaveData`: each key only when it is not empty.
    pub fn save(&self, out: &mut Compound) {
        if !self.left.is_empty() {
            out.insert(LEFT_KEY, self.left.clone());
        }
        if !self.right.is_empty() {
            out.insert(RIGHT_KEY, self.right.clone());
        }
    }

    /// Whether neither shoulder carries an entity.
    pub fn is_empty(&self) -> bool {
        self.left.is_empty() && self.right.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::players::PlayerPort;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryPlayers;

    fn parrot() -> Compound {
        Compound::new()
            .with("id", "minecraft:parrot")
            .with("Variant", 2i32)
            .with("Paper.Origin", "kept")
    }

    #[test]
    fn m11d_seam_mob_shoulder_round_trips_untouched() {
        let data = ShoulderData {
            left: parrot(),
            right: Compound::new().with("id", "minecraft:parrot"),
        };
        let mut nbt = Compound::new();
        data.save(&mut nbt);
        let mut loaded = ShoulderData::default();
        loaded.load(&nbt);
        assert_eq!(loaded, data);
        assert_eq!(
            loaded.left.get("Paper.Origin"),
            Some(&plank_nbt::Tag::String("kept".to_owned()))
        );
    }

    #[test]
    fn m11d_seam_mob_shoulder_omits_empty_sides() {
        let data = ShoulderData::default();
        let mut nbt = Compound::new();
        data.save(&mut nbt);
        assert!(nbt.is_empty(), "an empty shoulder writes no key");
        // A non-compound value reads as empty, like the source's codec.
        let mut loaded = ShoulderData::default();
        loaded.load(&Compound::new().with(LEFT_KEY, 7i32));
        assert!(loaded.is_empty());
    }

    #[test]
    fn m11d_seam_mob_shoulder_port_round_trips() {
        let mut players = MemoryPlayers::new();
        players.add(PlayerFacts::standing(5, Vec3::new(0.5, 64.0, 0.5)));
        let data = ShoulderData {
            right: parrot(),
            ..ShoulderData::default()
        };
        players.set_shoulders(5, data.clone());
        assert_eq!(players.shoulders(5), data);
        assert!(
            players.shoulders(6).is_empty(),
            "an unknown player has none"
        );
    }
}
