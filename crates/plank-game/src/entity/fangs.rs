//! `minecraft:evoker_fangs` (M11c1 SK seam: the record and its codec; IS implements the tick,
//! the bite and the evoker's spell).
//!
//! Saved keys (`addAdditionalSaveData`): `Warmup` (an int), then `Owner` (a UUID, omitted
//! without an owner). Until IS turns [`SIMULATED`] on, a stored fangs entity stays an opaque
//! record.

use plank_nbt::Compound;

use super::{Entity, EntityBase, EntityKind};

/// `EvokerFangs.ATTACK_DURATION`: the ticks the fangs live once they bite.
pub const ATTACK_DURATION: i32 = 20;
/// `LIFE_OFFSET`.
pub const LIFE_OFFSET: i32 = 2;
/// `ATTACK_TRIGGER_TICKS`.
pub const ATTACK_TRIGGER_TICKS: i32 = 14;

/// The keys the fangs' codec owns.
pub const KEYS: &[&str] = &["Warmup", "Owner"];

/// Whether stored fangs become records (IS turns it on).
pub const SIMULATED: bool = false;

/// The fangs' record (`EvokerFangs`'s fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EvokerFangs {
    /// `warmupDelayTicks` (`Warmup`).
    pub warmup: i32,
    /// `sentSpikeEvent` (not saved).
    pub sent_spike_event: bool,
    /// `lifeTicks` (not saved).
    pub life_ticks: i32,
    /// `owner` (`Owner`): the evoker's UUID.
    pub owner: Option<u128>,
}

impl EvokerFangs {
    /// The fresh record (`lifeTicks` 22).
    pub fn new(warmup: i32, owner: Option<u128>) -> Self {
        Self {
            warmup,
            sent_spike_event: false,
            life_ticks: ATTACK_DURATION + LIFE_OFFSET,
            owner,
        }
    }

    /// `readAdditionalSaveData`.
    pub fn load(stored: &Compound) -> Self {
        Self::new(
            stored.int("Warmup").unwrap_or(0),
            read_uuid(stored, "Owner"),
        )
    }

    /// `addAdditionalSaveData`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Warmup", self.warmup);
        if let Some(owner) = self.owner {
            out.insert("Owner", super::item::uuid_tag(owner));
        }
    }
}

/// Decodes stored fangs (the common keys, then the fangs' own).
pub fn decode(stored: &Compound, type_id: i32) -> Option<Box<Entity>> {
    let base: EntityBase = super::nbt::decode_common(stored, type_id, KEYS)?;
    Some(Box::new(Entity {
        base,
        kind: EntityKind::Fangs(EvokerFangs::load(stored)),
    }))
}

/// The fangs' tick (IS): nothing yet.
pub fn tick(world: &mut dyn crate::world::BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `UUIDUtil.CODEC`'s four ints, most significant first.
fn read_uuid(stored: &Compound, key: &str) -> Option<u128> {
    match stored.int_array(key)? {
        parts @ [_, _, _, _] => Some(parts.iter().fold(0u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    }
}
