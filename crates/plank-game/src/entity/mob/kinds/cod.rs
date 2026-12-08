//! `minecraft:cod` (FI): a schooling fish (schools of up to 8) with the cod's sounds; its
//! behaviour is the shared fish's ([`super::fish`]).

use super::super::Mob;
use super::super::sounds::{MobSoundSet, sound_id};
use crate::entity::ai::MobAi;

/// `registerGoals` of the cod: the schooling fish's.
pub fn register_goals(ai: &mut MobAi) {
    super::fish::register_goals(ai, true);
}

/// The cod's sounds (no step sound).
pub fn sounds(_mob: &Mob, _type_id: i32) -> MobSoundSet {
    MobSoundSet {
        ambient: sound_id("minecraft:entity.cod.ambient"),
        hurt: sound_id("minecraft:entity.cod.hurt"),
        death: sound_id("minecraft:entity.cod.death"),
        step: None,
    }
}
