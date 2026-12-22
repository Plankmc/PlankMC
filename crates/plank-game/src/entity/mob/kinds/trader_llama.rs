//! `minecraft:trader_llama` (M11d LL): a llama with a despawn delay tied to the wandering
//! trader that leads it.
//!
//! **Saved keys**: the llama's ([`LlamaData`]) plus `DespawnDelay` (default 47999).
//!
//! **Despawn** ([`tick_despawn`]): every server tick, a llama that is not tamed, not leashed
//! to something other than the trader, not ridden by exactly one player, not age-locked and
//! not persistence-required counts its delay down (the trader's delay when leashed to it,
//! its own otherwise) and discards itself at zero.
//!
//! **M11e hook**: the wandering trader is built there. [`tick_despawn`] takes the trader's
//! delay as an argument (the app passes it once the trader exists; today `None`), and
//! [`is_leashed_to_wandering_trader`] is the one place that will resolve the trader holder.

use plank_nbt::Compound;

use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::llama::{self, LlamaData, caravan, goals};
use crate::entity::ai::MobAi;
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::PanicGoal;
use crate::entity::ai::goal::target::{EntityClass, NearestAttackableTargetGoal, TargetSelector};
use crate::entity::data::SynchedData;

/// `TraderLlama.DEFAULT_DESPAWN_DELAY`.
pub const DEFAULT_DESPAWN_DELAY: i32 = 47_999;

/// `TraderLlama`'s fields: the llama and the despawn delay.
#[derive(Debug, Clone, PartialEq)]
pub struct TraderLlamaData {
    /// `Llama`'s fields.
    pub llama: LlamaData,
    /// `despawnDelay` (its field initializer is the default).
    pub despawn_delay: i32,
}

impl Default for TraderLlamaData {
    fn default() -> Self {
        Self {
            llama: LlamaData::default(),
            despawn_delay: DEFAULT_DESPAWN_DELAY,
        }
    }
}

impl TraderLlamaData {
    /// `readAdditionalSaveData`: the llama's keys, then `DespawnDelay`.
    pub fn load(&mut self, nbt: &Compound) {
        self.llama.load(nbt);
        self.despawn_delay = nbt.int("DespawnDelay").unwrap_or(DEFAULT_DESPAWN_DELAY);
    }

    /// `addAdditionalSaveData`: the llama's keys, then `DespawnDelay`.
    pub fn save(&self, out: &mut Compound) {
        self.llama.save(out);
        out.insert("DespawnDelay", self.despawn_delay);
    }
}

/// `TraderLlama`'s hooks.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        llama::register_goals(ai, type_id);
        // `TraderLlama.registerGoals`: a panic at 1, the trader defence at target 1, then
        // zombies (not zombified piglins) and illagers in sight at target 2.
        ai.goals.add(1, GoalKind::Panic(PanicGoal::new(2.0)));
        ai.targets
            .add(1, GoalKind::Llama(caravan::LlamaGoal::defend_trader()));
        ai.targets.add(
            2,
            GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
                EntityClass::Zombie,
                10,
                true,
                false,
                TargetSelector::NotZombifiedPiglin,
            )),
        );
        ai.targets.add(
            2,
            GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
                EntityClass::AbstractIllager,
                true,
            )),
        );
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: plank_types::Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        // `TraderLlama.finalizeSpawn`: an EVENT spawn is adult; then the llama's finalize
        // (which replaces the ageable group with the llama herd one).
        if fin.reason == crate::hooks::SpawnReason::Command
            && let Some(ageable) = &mut fin.mob.mob.ageable
        {
            ageable.age = 0;
        }
        llama::finalize(fin, group);
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        tick_despawn(cx, None);
    }

    fn interact(
        &self,
        cx: &mut MobCtx<'_>,
        player: i32,
        hand: crate::interaction::place_context::Hand,
    ) -> crate::interaction::use_on::InteractionResult {
        // `TraderLlama.doPlayerRide` refuses while the wandering trader leads it.
        let can_ride = !is_leashed_to_wandering_trader(&*cx.world, cx.mob());
        llama::interact_with(cx, player, hand, can_ride)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        llama::sounds(mob)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn is_food(&self, item: plank_items::ItemId) -> bool {
        llama::is_food(item)
    }

    fn player_controls(&self, mob: &Mob, _hands: &[plank_items::ItemId]) -> bool {
        llama::player_controls(mob)
    }

    fn can_jump(&self, mob: &Mob) -> bool {
        llama::can_jump(mob)
    }

    fn on_player_jump(&self, cx: &mut MobCtx<'_>, power: i32) {
        llama::on_player_jump(cx, power);
    }

    fn handle_start_jump(&self, cx: &mut MobCtx<'_>, scale: f32) {
        llama::handle_start_jump(cx, scale);
    }

    fn handle_stop_jump(&self, cx: &mut MobCtx<'_>) {
        llama::handle_stop_jump(cx);
    }

    fn tick_ridden(&self, cx: &mut MobCtx<'_>, rider: i32, input: plank_types::Vec3) {
        llama::tick_ridden(cx, rider, input);
    }

    fn ridden_input(
        &self,
        mob: &Mob,
        input: crate::entity::riding::RideInput,
        _game_time: i64,
    ) -> plank_types::Vec3 {
        llama::ridden_input(mob, input)
    }

    fn ridden_speed(&self, mob: &Mob, _rider_sprinting: bool) -> f32 {
        llama::ridden_speed(mob)
    }

    fn before_remove(&self, world: &mut dyn crate::world::BlockWorld, id: i32) {
        super::llama::caravan::leave(world, id);
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        llama::get_breed_offspring(cx, partner)
    }

    fn can_mate(&self, cx: &MobCtx<'_>, partner: i32) -> bool {
        // `TraderLlama` inherits `Llama.canMate`.
        llama::can_mate(cx, partner)
    }
}

/// The NBT keys the kind's codec owns.
pub const KEYS: &[&str] = &["DespawnDelay"];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &TraderLlamaData, synched: &mut SynchedData) {
    llama::sync_data(type_id, &data.llama, synched);
}

/// Whether `mob` is leashed to a wandering trader (M11e's entity): its leash holder resolves
/// to a stored entity of that type.
pub fn is_leashed_to_wandering_trader(world: &dyn crate::world::BlockWorld, mob: &Mob) -> bool {
    goals::is_leashed_to_wandering_trader(world, mob)
}

/// `TraderLlama.aiStep`'s despawn: `trader_delay` is the leading trader's delay once M11e
/// exists (today `None`, so the llama counts its own).
pub fn tick_despawn(cx: &mut MobCtx<'_>, trader_delay: Option<i32>) {
    let leashed_to_trader = is_leashed_to_wandering_trader(&*cx.world, cx.mob());
    if !can_despawn(cx, leashed_to_trader) {
        return;
    }
    let me = cx.id;
    let delay = {
        let Some(entity) = cx.world.context().entities.get_mut(me) else {
            return;
        };
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            return;
        };
        let Species::TraderLlama(data) = &mut mob.species else {
            return;
        };
        data.despawn_delay = if leashed_to_trader {
            trader_delay.map_or(data.despawn_delay - 1, |delay| delay - 1)
        } else {
            data.despawn_delay - 1
        };
        data.despawn_delay
    };
    if delay <= 0 {
        if let Some(entity) = cx.world.context().entities.get_mut(me)
            && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.mob.leash = None;
        }
        if let Some(entity) = cx.world.context().entities.get_mut(me) {
            entity.base.removal = Some(crate::entity::RemovalReason::Discarded);
        }
    }
}

/// `canDespawn`.
pub fn can_despawn(cx: &MobCtx<'_>, leashed_to_trader: bool) -> bool {
    let mob = cx.mob();
    let tamed = super::abstract_horse::with_horse(mob, super::abstract_horse::HorseData::is_tamed)
        .unwrap_or(false);
    let leashed = mob.mob.leash.is_some();
    let age_locked = mob.mob.ageable.is_some_and(|ageable| ageable.age_locked);
    let leashed_to_another = leashed && !leashed_to_trader;
    !(tamed
        || leashed_to_another
        || has_one_player_passenger(cx)
        || age_locked
        || mob.mob.persistence_required)
}

/// `hasExactlyOnePlayerPassenger`.
fn has_one_player_passenger(cx: &MobCtx<'_>) -> bool {
    let players: Vec<i32> = cx
        .world
        .players()
        .iter()
        .map(|facts| facts.entity_id)
        .collect();
    let passengers = &cx.base().passenger_ids;
    passengers.len() == 1 && players.contains(&passengers[0])
}
