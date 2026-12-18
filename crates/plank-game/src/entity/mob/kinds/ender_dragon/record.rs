//! The ender dragon's record fields (`EnderDragon`'s own fields beside the shared mob ones):
//! the saved phase, death timer and sitting damage, and the runtime state of a live dragon
//! (its flight history, node graph, phase instances, crystal link and flap timers).
//!
//! The runtime state is large (a 64-sample history, 24 nodes, 11 phase instances), so it lives
//! behind a box: every species value in the game carries this enum's largest variant, and the
//! dragon should cost one pointer there.
//!
//! Saved keys (`addAdditionalSaveData`): `DragonPhase` (the phase id), `DragonDeathTime`,
//! `sitting_damage_received`. The parts live in [`crate::entity::mob::state::MobState::parts`]
//! and are never saved, as in vanilla.

use std::ops::{Deref, DerefMut};

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use crate::entity::EntityKind;
use crate::entity::mob::kinds::ender_dragon::flight::{DragonFlightHistory, DragonNodes};
use crate::entity::mob::kinds::ender_dragon::phases::{DragonFightLink, DragonPhase, PhaseStates};
use crate::world::BlockWorld;

/// `EnderDragon`'s fields: a pointer to the live state (see the module documentation).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EnderDragonData {
    inner: Box<DragonInner>,
}

impl Deref for EnderDragonData {
    type Target = DragonInner;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for EnderDragonData {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

/// The dragon's fields themselves.
#[derive(Debug, Clone, PartialEq)]
pub struct DragonInner {
    /// The phase manager's instances and current phase (`DragonPhase` on disk).
    pub phases: PhaseStates,
    /// `DragonFlightHistory` (not saved).
    pub history: DragonFlightHistory,
    /// The 24 island nodes and the pathfinder's state (not saved).
    pub nodes: DragonNodes,
    /// `yRotA` (not saved).
    pub y_rot_a: f32,
    /// `flapTime` (not saved).
    pub flap_time: f32,
    /// `oFlapTime` (not saved).
    pub o_flap_time: f32,
    /// `inWall` (not saved).
    pub in_wall: bool,
    /// `growlTime` (not saved; starts at 100).
    pub growl_time: i32,
    /// `nearestCrystal`'s entity id (not saved).
    pub nearest_crystal: Option<i32>,
    /// The fight manager's link, when DF attaches one (not saved on the dragon).
    pub fight: Option<DragonFightLink>,
    /// `getFightOrigin` (the fight's; zero until DF attaches one).
    pub fight_origin: BlockPos,
    /// `sittingDamageReceived` (`sitting_damage_received` on disk).
    pub sitting_damage_received: f32,
    /// The health a hurt started from (the sitting damage rule reads it).
    pub health_before_hurt: Option<f32>,
    /// `dragonDeathTime` (`DragonDeathTime` on disk).
    pub death_time: i32,
    /// The motion a tick started with, before the shared small-motion cut (the dragon's
    /// `aiStep` does not cut it): the travel restores it.
    pub stashed_motion: Vec3,
    /// The head yaw a tick started with, before the shared look control (the dragon's `aiStep`
    /// does not run it): the end of the step restores it.
    pub stashed_head_yaw: f32,
}

impl Default for DragonInner {
    fn default() -> Self {
        Self {
            phases: PhaseStates::default(),
            history: DragonFlightHistory::default(),
            nodes: DragonNodes::default(),
            y_rot_a: 0.0,
            flap_time: 0.0,
            o_flap_time: 0.0,
            in_wall: false,
            growl_time: 100,
            nearest_crystal: None,
            fight: None,
            fight_origin: BlockPos::new(0, 0, 0),
            sitting_damage_received: 0.0,
            health_before_hurt: None,
            death_time: 0,
            stashed_motion: Vec3::ZERO,
            stashed_head_yaw: 0.0,
        }
    }
}

impl DragonInner {
    /// The current phase.
    pub const fn phase(&self) -> DragonPhase {
        self.phases.current
    }

    /// Reads the saved keys (`readAdditionalSaveData`'s species part).
    pub fn load(&mut self, nbt: &Compound) {
        if let Some(id) = nbt.int("DragonPhase") {
            self.phases.begin_loaded(DragonPhase::from_id(id));
        }
        self.death_time = nbt.int("DragonDeathTime").unwrap_or(0);
        self.sitting_damage_received = nbt.float("sitting_damage_received").unwrap_or(0.0);
    }

    /// Writes the saved keys (`addAdditionalSaveData`'s species part).
    pub fn save(&self, out: &mut Compound) {
        out.insert("DragonPhase", self.phases.current.id());
        out.insert("DragonDeathTime", self.death_time);
        out.insert("sitting_damage_received", self.sitting_damage_received);
    }
}

/// The NBT keys the kind's codec owns.
pub const KEYS: &[&str] = &["DragonPhase", "DragonDeathTime", "sitting_damage_received"];

/// Takes the dragon's data out of the stored mob `id` (the detach pattern: the tick owns it
/// while it runs), `None` for another kind or a missing record.
pub fn take(world: &mut dyn BlockWorld, id: i32) -> Option<EnderDragonData> {
    let entity = world.context().entities.get_mut(id)?;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return None;
    };
    match &mut mob.species {
        crate::entity::mob::species::Species::EnderDragon(data) => Some(std::mem::take(data)),
        _ => None,
    }
}

/// Puts the dragon's data back into the stored mob `id`.
pub fn put(world: &mut dyn BlockWorld, id: i32, data: EnderDragonData) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if let crate::entity::mob::species::Species::EnderDragon(slot) = &mut mob.species {
        *slot = data;
    }
}

/// The dragon's data of the stored mob `id`, read only.
pub fn of(world: &dyn BlockWorld, id: i32) -> Option<&EnderDragonData> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    match &mob.species {
        crate::entity::mob::species::Species::EnderDragon(data) => Some(data),
        _ => None,
    }
}

/// The dragon's data of the stored mob `id`, mutably.
pub fn of_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut EnderDragonData> {
    let entity = world.context().entities.get_mut(id)?;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return None;
    };
    match &mut mob.species {
        crate::entity::mob::species::Species::EnderDragon(data) => Some(data),
        _ => None,
    }
}

/// Changes the phase of the stored dragon `id` through the one entry point (the manager's
/// `setPhase`): the old phase's end hook runs with the world first (the flaming phase
/// discards its breath cloud), then the new phase begins. The data leaves the world for the
/// call, so the hook may touch it.
pub fn set_phase(world: &mut dyn BlockWorld, id: i32, phase: DragonPhase) {
    let Some(mut data) = take(world, id) else {
        return;
    };
    data.phases.set_phase(world, phase);
    put(world, id, data);
}

/// Whether `entity` is the dragon.
pub fn is_dragon(entity: &crate::entity::Entity) -> bool {
    matches!(entity.kind, EntityKind::Mob(ref mob) if matches!(mob.species, crate::entity::mob::species::Species::EnderDragon(_)))
}
