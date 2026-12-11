//! `minecraft:nautilus` (M11d NT): the living nautilus.
//!
//! **Record** ([`NautilusData`]): the shared nautilus base ([`NautilusBase`]): the tamable
//! base's `Owner`/`Sitting`, the dash flag and cooldown, the pending jump scale. No variant
//! exists in 26.3 (only the zombie nautilus has one).
//!
//! **Synched** ([`sync_data`]): `DASH` from the base.
//!
//! **Spawn** ([`Hooks::finalize`]): the brain's attack target cooldown from `L`, then the
//! ageable and `Mob` parts. `check_spawn_rules` is `AbstractNautilus.checkNautilusSpawnRules`:
//! between sea level − 25 and sea level − 5, water below and a water block above.
//!
//! **Behaviour**: the tameable base's interaction (taming with pufferfish, feeding, saddle and
//! body armour, riding), the ridden dash, the air supply and the brain.

use plank_items::ItemId;
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use super::abstract_nautilus::{self, NautilusBase};
use crate::entity::data::SynchedData;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// `Nautilus`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NautilusData {
    /// `AbstractNautilus`'s shared state.
    pub base: NautilusBase,
}

impl NautilusData {
    /// `readAdditionalSaveData`'s species part: the shared base.
    pub fn load(&mut self, nbt: &Compound) {
        self.base.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part: the shared base.
    pub fn save(&self, out: &mut Compound) {
        self.base.save(out);
    }
}

/// The NBT keys the kind's codec owns (the shared base's).
pub const KEYS: &[&str] = abstract_nautilus::KEYS;

/// The nautilus hooks of the D1 dispatch.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        ai::register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        abstract_nautilus::finalize(fin, group);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        _reason: crate::hooks::SpawnReason,
        pos: BlockPos,
        _l: &mut dyn RandomSource,
    ) -> bool {
        check_spawn_rules(world, pos)
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut crate::entity::ai::AiCx<'_, '_>,
        brain: Option<&mut crate::entity::ai::brain::Brain>,
    ) {
        if let Some(brain) = brain {
            brain.tick(cx);
            ai::update_activity(brain);
        }
        // `AbstractNautilus.customServerAiStep`'s checkRestriction after the brain.
        abstract_nautilus::check_restriction(&mut *cx.mob);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        abstract_nautilus::interact(cx, player, hand)
    }

    fn is_food(&self, item: ItemId) -> bool {
        abstract_nautilus::is_food(item)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        abstract_nautilus::sounds(mob, false)
    }

    fn pre_tick(&self, cx: &mut MobCtx<'_>) -> bool {
        abstract_nautilus::pre_tick(cx);
        false
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        abstract_nautilus::post_tick(cx);
    }

    fn after_hurt(
        &self,
        cx: &mut MobCtx<'_>,
        source: &crate::living::damage::DamageSource,
        outcome: &crate::living::damage::HurtOutcome,
    ) {
        if outcome.hurt {
            abstract_nautilus::anger_at_attacker(cx, source);
        }
    }

    fn can_use_saddle(&self, mob: &Mob) -> bool {
        abstract_nautilus::can_use_saddle(mob)
    }

    fn player_controls(&self, mob: &Mob, _hands: &[ItemId]) -> bool {
        super::super::saddle::is_saddled(mob)
    }

    fn can_jump(&self, mob: &Mob) -> bool {
        abstract_nautilus::can_jump(mob)
    }

    fn on_player_jump(&self, cx: &mut MobCtx<'_>, power: i32) {
        abstract_nautilus::on_player_jump(cx, power);
    }

    fn handle_start_jump(&self, cx: &mut MobCtx<'_>, scale: f32) {
        abstract_nautilus::handle_start_jump(cx, scale);
    }

    fn handle_stop_jump(&self, cx: &mut MobCtx<'_>) {
        abstract_nautilus::handle_stop_jump(cx);
    }

    fn tick_ridden(&self, cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
        abstract_nautilus::tick_ridden(cx, rider, input);
    }

    fn ridden_input(
        &self,
        mob: &Mob,
        input: crate::entity::riding::RideInput,
        game_time: i64,
    ) -> Vec3 {
        abstract_nautilus::ridden_input(mob, input, game_time)
    }

    fn ridden_speed(&self, mob: &Mob, _rider_sprinting: bool) -> f32 {
        abstract_nautilus::ridden_speed(mob)
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        _partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        let type_id = cx.type_id();
        let pos = cx.base().pos;
        let owner = cx
            .mob()
            .species
            .nautilus_base()
            .filter(|base| base.tame.tame)
            .and_then(|base| base.tame.owner);
        let mut child = super::super::spawn::create(cx.world, type_id, pos);
        // `Nautilus.getBreedOffspring`: a tamed parent's baby keeps its owner and is tamed.
        if let Some(owner) = owner
            && let crate::entity::EntityKind::Mob(mob) = &mut child.kind
            && let Some(base) = mob.species.nautilus_base_mut()
        {
            base.tame.set_owner(Some(owner));
            base.tame.tame = true;
        }
        super::super::breeding::BreedOffspring::Child(Box::new(child))
    }

    fn remove_when_far_away(
        &self,
        _species: &super::super::species::Species,
        _named: bool,
        _tick_count: i32,
    ) -> Option<bool> {
        // `AbstractNautilus.removeWhenFarAway`: always.
        Some(true)
    }
}

/// `AbstractNautilus.checkNautilusSpawnRules`: between sea level − 25 and sea level − 5, water
/// below the candidate and a water block above it.
pub fn check_spawn_rules(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let sea_level = world.context_ref().environment.sea_level;
    let min_y = sea_level - 25;
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    pos.y >= min_y
        && pos.y <= sea_level - 5
        && crate::fluids::state::fluid_state(world.state(below)).is_water()
        && crate::blocks::families::state::name(world.state(above)) == "minecraft:water"
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &NautilusData, synched: &mut SynchedData) {
    abstract_nautilus::sync_data(type_id, &data.base, synched);
}

#[path = "nautilus/ai.rs"]
pub(crate) mod ai;

#[cfg(test)]
#[path = "nautilus/tests.rs"]
mod tests;
