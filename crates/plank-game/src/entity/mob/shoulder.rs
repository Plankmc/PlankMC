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

    /// The parrot variant on a shoulder (the metadata value): a saved parrot's clamped
    /// `Variant`, `None` for another entity or an empty side (`extractParrotVariant`).
    pub fn parrot_variant(tag: &Compound) -> Option<u32> {
        if tag.string("id") != Some("minecraft:parrot") {
            return None;
        }
        let variant = tag.int("Variant").unwrap_or(0).clamp(0, 4);
        Some(u32::try_from(variant).unwrap_or(0))
    }
}

// ---------------------------------------------------------------------------------------------
// Behaviour (M11d PR): landing on a shoulder and dropping off it.
// ---------------------------------------------------------------------------------------------

use crate::entity::mob::MobCtx;
use crate::world::BlockWorld;

use super::Mob;
use crate::entity::EntityKind;
use crate::entity::ai::goal::tame;
use crate::entity::mob::kinds::parrot;

/// `ShoulderRidingEntity.RIDE_COOLDOWN`: the ticks before a parrot may land again.
pub const RIDE_COOLDOWN: i32 = 100;

/// The parrot's shoulder cooldown counter, incremented every tick (`ShoulderRidingEntity.tick`).
pub fn tick_ride_cooldown(cx: &mut MobCtx<'_>) {
    if let Some(data) = parrot_of_mut(cx) {
        data.shoulder_cooldown += 1;
    }
}

/// `ShoulderRidingEntity.canSitOnShoulder`: the cooldown is over.
pub fn can_sit_on_shoulder(cx: &MobCtx<'_>) -> bool {
    parrot::data(&cx.mob().species).is_some_and(|data| data.shoulder_cooldown > RIDE_COOLDOWN)
}

/// `TamableAnimal.isInSittingPose` of the parrot.
pub fn is_in_sitting_pose(cx: &MobCtx<'_>) -> bool {
    parrot::data(&cx.mob().species).is_some_and(|data| data.sitting_pose)
}

/// `ShoulderRidingEntity.setEntityOnShoulder(player)`: the saved parrot goes on the left
/// shoulder first, then the right; the mob leaves the level. False when the player cannot take
/// it (a passenger, airborne, in water or powder snow) or both shoulders are full.
pub fn set_entity_on_shoulder(cx: &mut MobCtx<'_>, player: i32) -> bool {
    let Some(facts) = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .copied()
    else {
        return false;
    };
    let in_water =
        crate::fluids::state::fluid_state(cx.world.state(block_of(facts.feet))).is_water();
    let in_powder_snow = crate::blocks::families::state::name(cx.world.state(block_of(facts.feet)))
        == "minecraft:powder_snow";
    if cx.players.vehicle(player).is_some() || !facts.on_ground || in_water || in_powder_snow {
        return false;
    }
    let mut shoulders = cx.players.shoulders(player);
    let left = shoulders.left.is_empty();
    if !left && !shoulders.right.is_empty() {
        return false;
    }
    let Some(entity) = cx.entity() else {
        return false;
    };
    let Some(mut saved) = crate::entity::nbt::encode(entity) else {
        return false;
    };
    // `saveWithoutId` then `putString("id", ...)`.
    saved.remove("id");
    saved.insert("id", "minecraft:parrot");
    if left {
        shoulders.left = saved;
    } else {
        shoulders.right = saved;
    }
    cx.players.set_shoulders(player, shoulders);
    cx.players.set_shoulder_time(player, cx.world.game_time());
    crate::entity::mob::remove_mob(cx.world, cx.id, crate::entity::RemovalReason::Discarded);
    true
}

/// The block position of a position (`BlockPos.containing`).
fn block_of(pos: plank_types::Vec3) -> plank_types::BlockPos {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
    plank_types::BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// What a player's tick says about dropping the shoulder entities (`ServerPlayer`'s release
/// conditions).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent release conditions"
)]
pub struct ShoulderRelease {
    /// `fallDistance` above 0.5.
    pub falling: bool,
    /// In water.
    pub in_water: bool,
    /// `abilities.flying`.
    pub flying: bool,
    /// Sleeping.
    pub sleeping: bool,
    /// In powder snow.
    pub in_powder_snow: bool,
}

/// `ServerPlayer.removeEntitiesOnShoulder`: the entities drop off (and the caller respawns
/// them) once the 20-tick grace is over. `None` when nothing was released.
pub fn remove_entities_on_shoulder(
    players: &mut dyn crate::entity::players::PlayerPort,
    world: &dyn BlockWorld,
    player: i32,
) -> Option<ShoulderData> {
    let shoulders = players.shoulders(player);
    if shoulders.is_empty() {
        return None;
    }
    if players.shoulder_time(player) + 20 >= world.game_time() {
        return None;
    }
    players.set_shoulders(player, ShoulderData::default());
    Some(shoulders)
}

/// `ServerPlayer.handleShoulderEntities`'s release gate, then the removal.
pub fn handle_shoulder_entities(
    players: &mut dyn crate::entity::players::PlayerPort,
    world: &dyn BlockWorld,
    player: i32,
    release: ShoulderRelease,
) -> Option<ShoulderData> {
    if release.falling
        || release.in_water
        || release.flying
        || release.sleeping
        || release.in_powder_snow
    {
        remove_entities_on_shoulder(players, world, player)
    } else {
        None
    }
}

/// `ServerPlayer.respawnEntityOnShoulder`: the saved compound becomes a mob again at `pos`
/// (the player's feet + 0.7), its owner set to `owner` when it is a tamable parrot. Returns
/// the new entity id.
pub fn respawn_on_shoulder(
    world: &mut dyn BlockWorld,
    tag: &Compound,
    pos: plank_types::Vec3,
    owner: Option<u128>,
) -> Option<i32> {
    if tag.is_empty() {
        return None;
    }
    let mut e = world.context().entity_random.clone();
    let decoded = crate::entity::nbt::decode_with(tag, &mut e);
    world.context().entity_random = e;
    let crate::entity::nbt::Decoded::Record(entity) = decoded else {
        return None;
    };
    let mut entity = *entity;
    if let EntityKind::Mob(mob) = &mut entity.kind
        && let super::species::Species::Parrot(data) = &mut mob.species
    {
        data.tame.set_owner(owner);
        data.tame.tame = owner.is_some();
    }
    entity.base.pos = pos;
    entity.base.old_pos = pos;
    entity.base.sync_position = true;
    Some(world.context().entities.add(entity))
}

/// The parrot fields of `cx`, mutable.
fn parrot_of_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut parrot::ParrotData> {
    match &mut cx.mob_mut().species {
        super::species::Species::Parrot(data) => Some(data),
        _ => None,
    }
}

/// The tame state of the mob in `cx`, if it embeds it (used by the shoulder tests).
pub fn tame_of(mob: &Mob) -> Option<&crate::entity::mob::tame::TameData> {
    tame::tame_data(mob)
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
