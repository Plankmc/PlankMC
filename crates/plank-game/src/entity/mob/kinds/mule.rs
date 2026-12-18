//! `minecraft:mule` (M11d HC): the sterile child of a horse and a donkey, chested like the
//! donkey and with the abstract horse's shared behaviour.
//!
//! A mule never mates (`AbstractHorse.canMate` answers false) and `getBreedOffspring` would
//! make another mule; its chest and interaction are the donkey's, its sounds its own.

use plank_nbt::Compound;

use super::abstract_chested_horse::{self, ChestData};
use super::abstract_horse::{self, HorseData};
use crate::entity::data::SynchedData;

/// `Mule`'s fields: the horse base and the chest.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MuleData {
    /// `AbstractHorse`'s fields.
    pub horse: HorseData,
    /// `AbstractChestedHorse`'s chest.
    pub chest: ChestData,
}

impl MuleData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.horse.load(nbt);
        self.chest.load(nbt);
        let _locked = self.chest.load_inventory(nbt, &mut self.horse.inventory);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        self.horse.save(out);
        self.chest.save(out);
        self.chest.save_inventory(out, &self.horse.inventory);
    }
}

/// `Mule`'s hooks: HC overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn player_controls(&self, mob: &super::super::Mob, _hands: &[plank_items::ItemId]) -> bool {
        super::abstract_horse::player_controls(mob)
    }
    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        crate::entity::mob::kinds::horse::register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut crate::entity::mob::spawn::Finalize<'_, '_>,
        group: &mut crate::entity::mob::spawn::SpawnGroupData,
        pos: plank_types::Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        abstract_chested_horse::finalize(fin, group);
    }

    fn interact(
        &self,
        cx: &mut super::super::MobCtx<'_>,
        player: i32,
        hand: crate::interaction::place_context::Hand,
    ) -> crate::interaction::use_on::InteractionResult {
        super::donkey::interact(cx, player, hand)
    }

    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        crate::entity::mob::kinds::horse::check_spawn_rules(world, reason, pos)
    }

    fn pre_ai_step(&self, cx: &mut super::super::MobCtx<'_>) {
        crate::entity::mob::kinds::horse::pre_ai_step(cx);
    }

    fn ai_step(&self, cx: &mut super::super::MobCtx<'_>) {
        crate::entity::mob::kinds::horse::ai_step(cx);
    }

    fn post_tick(&self, cx: &mut super::super::MobCtx<'_>) {
        crate::entity::mob::kinds::horse::post_tick(cx);
    }

    fn after_hurt(
        &self,
        cx: &mut super::super::MobCtx<'_>,
        _source: &crate::living::damage::DamageSource,
        outcome: &crate::living::damage::HurtOutcome,
    ) {
        if outcome.hurt {
            crate::entity::mob::kinds::horse::after_hurt(cx);
        }
    }

    fn is_food(&self, item: plank_items::ItemId) -> bool {
        abstract_horse::is_food(item)
    }

    fn sounds(&self, _mob: &super::super::Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds()
    }

    fn experience_reward(&self, cx: &mut super::super::MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn can_use_saddle(&self, mob: &super::super::Mob) -> bool {
        crate::entity::mob::kinds::horse::can_use_saddle(mob)
    }

    fn can_jump(&self, mob: &super::super::Mob) -> bool {
        crate::entity::mob::kinds::horse::can_jump(mob)
    }

    fn on_player_jump(&self, cx: &mut super::super::MobCtx<'_>, power: i32) {
        crate::entity::mob::kinds::horse::on_player_jump(cx, power);
    }

    fn handle_start_jump(&self, cx: &mut super::super::MobCtx<'_>, scale: f32) {
        crate::entity::mob::kinds::horse::handle_start_jump(cx, scale);
    }

    fn handle_stop_jump(&self, cx: &mut super::super::MobCtx<'_>) {
        crate::entity::mob::kinds::horse::handle_stop_jump(cx);
    }

    fn tick_ridden(&self, cx: &mut super::super::MobCtx<'_>, rider: i32, input: plank_types::Vec3) {
        crate::entity::mob::kinds::horse::tick_ridden(cx, rider, input);
    }

    fn ridden_input(
        &self,
        mob: &super::super::Mob,
        input: crate::entity::riding::RideInput,
        _game_time: i64,
    ) -> plank_types::Vec3 {
        crate::entity::mob::kinds::horse::ridden_input(mob, input)
    }

    fn ridden_speed(&self, mob: &super::super::Mob, _rider_sprinting: bool) -> f32 {
        crate::entity::mob::kinds::horse::ridden_speed(mob)
    }

    fn get_breed_offspring(
        &self,
        cx: &mut super::super::MobCtx<'_>,
        _partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        let Some(type_id) = crate::entity::types::type_id("minecraft:mule") else {
            return super::super::breeding::BreedOffspring::Generic;
        };
        let pos = cx.base().pos;
        super::super::breeding::BreedOffspring::Child(Box::new(super::super::spawn::create(
            cx.world, type_id, pos,
        )))
    }
}

/// The NBT keys the kind's codec owns.
pub const KEYS: &[&str] = &[
    "Owner",
    "Tame",
    "Bred",
    "EatingHaystack",
    "Temper",
    "ChestedHorse",
    "Items",
    "SaddleItem",
    "ArmorItem",
];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &MuleData, synched: &mut SynchedData) {
    crate::entity::mob::kinds::horse::sync_data(type_id, &data.horse, synched);
    abstract_chested_horse::sync_data(type_id, &data.chest, synched);
}

/// `Mule`'s sound set: the mule's own ambient, hurt and death, the horse's step.
pub fn sounds() -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    MobSoundSet {
        ambient: sound_id("minecraft:entity.mule.ambient"),
        hurt: sound_id("minecraft:entity.mule.hurt"),
        death: sound_id("minecraft:entity.mule.death"),
        step: sound_id("minecraft:entity.horse.step"),
    }
}
