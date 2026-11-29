//! Mobs (M11a design §3.1): the mob record ([`Mob`]) of [`crate::entity::EntityKind::Mob`],
//! its context during its own tick ([`MobCtx`]) and the parts every mob rule shares.
//!
//! The record keeps what other rules read and write while this mob's AI is out (health and
//! damage, the target, equipment, the body, age and love, `noActionTime`); only the
//! [`crate::entity::ai::MobAi`] leaves it during the mob's own tick (the detach pattern,
//! design D16). Code outside the tick that must write to a detached AI pushes an
//! [`state::AiNote`] to [`state::MobState::ai_inbox`].
//!
//! Modules and owners (design §5): [`state`], [`species`], [`nbt`], [`living`], [`spawn`],
//! [`equipment`] (MB); [`tick`], [`death`], [`sounds`], [`push`] (LT); [`breeding`] (GL);
//! [`drops`], [`attack`] (DR); [`pickup`], [`convert`] (ZS); [`kinds`] (SK dispatch, one file
//! per species).
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    clippy::struct_field_names,
    reason = "SK stub: MB fills the bodies and drops this allow"
)]

pub mod attack;
pub mod breeding;
pub mod convert;
pub mod death;
pub mod drops;
pub mod equipment;
pub mod kinds;
pub mod living;
pub mod nbt;
pub mod pickup;
pub mod push;
pub mod sounds;
pub mod spawn;
pub mod species;
pub mod state;
pub mod tick;
#[cfg(test)]
pub(crate) mod trace;

use std::sync::Arc;

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use crate::entity::ai::path::node::NodeArena;
use crate::entity::ai::{LivingFacts, MobAi};
use crate::entity::players::PlayerPort;
use crate::entity::{Entity, EntityBase, EntityKind, EntityRef};
use crate::hooks::{GameHooks, TargetReason};
use crate::living::LivingState;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::difficulty::DifficultyInstance;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::{BlockWorld, Environment, Rules};
use species::Species;
use state::MobState;

/// One mob (`Mob` and its subclasses' fields): the record of
/// [`crate::entity::EntityKind::Mob`].
#[derive(Debug, Clone, PartialEq)]
pub struct Mob {
    /// `LivingEntity`'s state; stays in the record, always.
    pub living: LivingState,
    /// `Mob`'s own state; stays in the record, always.
    pub mob: MobState,
    /// The species and its own fields; stays in the record, always.
    pub species: Species,
    /// The AI: `None` only while this mob's own tick runs (detached).
    pub ai: Option<Box<MobAi>>,
}

/// What the tick of one mob keeps aside in [`crate::world::WorldContext::mob_tick`] (design
/// §3.1): the detached mob, the block updates it must hear when its AI is back, and the path
/// node arena every search reuses.
#[derive(Debug, Default)]
pub struct MobTickScratch {
    /// The mob whose AI is detached, if any.
    pub detached: Option<i32>,
    /// Block updates the detached mob's navigation hears when its AI is back (rule 3).
    pub pending: Vec<BlockPos>,
    /// The node arena of the pathfinder (taken out for a search, put back after).
    pub arena: NodeArena,
}

/// The context of a mob during its own tick (design §3.1): the world, the players and the
/// mob's id.
pub struct MobCtx<'w> {
    /// The level.
    pub world: &'w mut dyn BlockWorld,
    /// The players of the level.
    pub players: &'w mut dyn PlayerPort,
    /// The mob's entity id.
    pub id: i32,
}

impl MobCtx<'_> {
    /// The mob's record, `None` once it left the store.
    pub fn entity(&self) -> Option<&Entity> {
        self.world.context_ref().entities.get(self.id)
    }

    /// The mob's common fields (panics only on a removed self).
    pub fn base(&self) -> &EntityBase {
        &self
            .entity()
            .unwrap_or_else(|| panic!("mob {} left the store during its tick", self.id))
            .base
    }

    /// The mob's common fields, mutable (panics only on a removed self).
    pub fn base_mut(&mut self) -> &mut EntityBase {
        let id = self.id;
        &mut self
            .world
            .context()
            .entities
            .get_mut(id)
            .unwrap_or_else(|| panic!("mob {id} left the store during its tick"))
            .base
    }

    /// The mob's record (panics only on a removed self or a record of another kind).
    pub fn mob(&self) -> &Mob {
        match self.entity().map(|entity| &entity.kind) {
            Some(EntityKind::Mob(mob)) => mob,
            _ => panic!("entity {} is not a mob in the store", self.id),
        }
    }

    /// The mob's record, mutable (panics only on a removed self or a record of another kind).
    pub fn mob_mut(&mut self) -> &mut Mob {
        let id = self.id;
        match self
            .world
            .context()
            .entities
            .get_mut(id)
            .map(|entity| &mut entity.kind)
        {
            Some(EntityKind::Mob(mob)) => mob,
            _ => panic!("entity {id} is not a mob in the store"),
        }
    }

    /// Whether the mob is still in the store and not dead.
    pub fn is_alive(&self) -> bool {
        false
    }

    /// The entity random (`E`, design D5).
    pub fn e(&mut self) -> &mut JavaRandom {
        &mut self.world.context().entity_random
    }

    /// The level random (`L`, design D5).
    pub fn l(&mut self) -> &mut LegacyRandom {
        &mut self.world.context().random
    }

    /// The brains' shuffle random (`G`, design D14).
    pub fn g(&mut self) -> &mut JavaRandom {
        &mut self.world.context().shuffle_random
    }

    /// The level's game time.
    pub fn game_time(&self) -> i64 {
        self.world.game_time()
    }

    /// The game rules.
    pub fn rules(&self) -> Rules {
        self.world.context_ref().rules
    }

    /// The level's environment.
    pub fn environment(&self) -> Environment {
        self.world.context_ref().environment
    }

    /// The plugin hooks.
    pub fn hooks(&self) -> Arc<dyn GameHooks> {
        Arc::clone(&self.world.context_ref().hooks)
    }

    /// The mob's `minecraft:entity_type` id.
    pub fn type_id(&self) -> i32 {
        self.base().type_id
    }

    /// The value of the mob's attribute `name`.
    pub fn attribute(&self, name: &str) -> f64 {
        0.0
    }

    /// The mob's eye position.
    pub fn eye_pos(&self) -> Vec3 {
        Vec3::default()
    }

    /// The local difficulty at the mob (design D9).
    pub fn difficulty(&self) -> DifficultyInstance {
        DifficultyInstance::default()
    }

    /// `getTarget`: the target through the `asValidTarget` filter.
    pub fn target(&self) -> Option<EntityRef> {
        None
    }

    /// `setTarget` with the `entity.target` hook (GS's `goal::set_target`); whether the
    /// target changed.
    pub fn set_target(&mut self, target: Option<EntityRef>, reason: TargetReason) -> bool {
        false
    }

    /// The AI's snapshot of the living entity `entity` (players and stored living entities).
    pub fn living(&self, entity: EntityRef) -> Option<LivingFacts> {
        None
    }

    /// The living entities in `aabb` that pass `pred`, in index order.
    pub fn living_in(
        &self,
        aabb: &Aabb,
        pred: &mut dyn FnMut(&LivingFacts) -> bool,
    ) -> Vec<LivingFacts> {
        Vec::new()
    }

    /// The nearest player within `max_dist` of `from` that passes `pred` (level join order on
    /// ties).
    pub fn nearest_player(
        &self,
        from: Vec3,
        max_dist: f64,
        pred: &mut dyn FnMut(&LivingFacts) -> bool,
    ) -> Option<LivingFacts> {
        None
    }

    /// `level.setBlock` from the mob's tick, then the detached navigation hears the pending
    /// block updates (design §3.1 rule 3).
    pub fn set_block(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags) -> bool {
        crate::world::set_block(self.world, pos, state, flags, UPDATE_LIMIT)
    }

    /// Hurts `victim` (a player through the port, a stored mob through
    /// [`living::hurt_stored`]).
    pub fn hurt(&mut self, victim: EntityRef, source: &DamageSource, amount: f32) -> HurtOutcome {
        HurtOutcome::default()
    }

    /// Runs `f` on the attached AI of the mob `id` (rule 4); `None` when it has none.
    pub fn with_other_ai<R>(
        &mut self,
        id: i32,
        f: impl FnOnce(&mut MobAi, &mut Mob) -> R,
    ) -> Option<R> {
        None
    }

    /// Plays `sound` at the mob, in its sound category.
    pub fn sound(&mut self, sound: u32, volume: f32, pitch: f32) {}

    /// Queues entity event `event` (`level.broadcastEntityEvent`).
    pub fn entity_event(&mut self, event: i8) {}
}
