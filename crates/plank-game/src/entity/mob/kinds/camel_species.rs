//! `minecraft:camel` (M11d SK-M seam, tranche B): the species data and its hook table.
//! RD implements the riding parts and HA the horse base; both flip
//! `Species::has_runtime_codec` when they are done.
//!
//! The M11c1 camel base in [`super::camel`] is shared with the camel husk: RD's split holds
//! the same [`super::camel::CamelState`] here as the camel husk holds in its data, and the
//! base helpers read either.
use plank_nbt::Compound;
use plank_types::Vec3;

use crate::entity::data::SynchedData;

use super::super::species::Species;
use plank_items::ItemId;

/// `Camel`'s fields: the camel base's state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CamelData {
    /// The camel state (pose tick, dash, eating, temper, ...).
    pub camel: super::camel::CamelState,
}

impl CamelData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.camel.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        self.camel.save(out);
    }
}

/// `Camel`'s hooks: RD and HA override only the hooks they implement.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        super::camel::register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut super::super::spawn::Finalize<'_, '_>,
        group: &mut super::super::spawn::SpawnGroupData,
        pos: Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        let time = fin.world.game_time();
        super::camel::finalize(fin.mob, time);
        group
            .ageable
            .get_or_insert_with(|| super::super::spawn::AgeableGroup {
                baby_chance: 0.2,
                ..super::super::spawn::AgeableGroup::default()
            });
        fin.ageable(group);
        fin.mob_part();
    }

    /// `Camel.checkCamelSpawnRules`: the block below is in `#minecraft:camels_spawnable_on`
    /// and the position is bright enough, for every spawn reason.
    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        _reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
        crate::blocks::families::state::in_static_tag(
            world.state(below),
            "minecraft:camels_spawnable_on",
        ) && crate::world::light::raw_brightness(world, pos, 0) > 8
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut crate::entity::ai::AiCx<'_, '_>,
        brain: Option<&mut crate::entity::ai::brain::Brain>,
    ) {
        super::camel::custom_server_ai_step(cx, brain);
    }

    fn pre_ai_step(&self, cx: &mut crate::entity::mob::MobCtx<'_>) {
        super::camel::pre_ai_step(cx);
    }

    fn ai_step(&self, cx: &mut crate::entity::mob::MobCtx<'_>) {
        super::camel::ai_step(cx);
    }

    fn post_tick(&self, cx: &mut crate::entity::mob::MobCtx<'_>) {
        super::camel::post_tick(cx);
    }

    fn on_hurt(
        &self,
        cx: &mut crate::entity::mob::MobCtx<'_>,
        source: &crate::living::damage::DamageSource,
        outcome: &crate::living::damage::HurtOutcome,
    ) {
        let _ = source;
        super::camel::on_hurt(cx, outcome);
    }

    fn interact(
        &self,
        cx: &mut crate::entity::mob::MobCtx<'_>,
        player: i32,
        hand: crate::interaction::place_context::Hand,
    ) -> crate::interaction::use_on::InteractionResult {
        super::camel::interact(cx, player, hand)
    }

    fn experience_reward(&self, cx: &mut crate::entity::mob::MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn max_head_yaw(&self, mob: &crate::entity::mob::Mob) -> f32 {
        let _ = mob;
        super::camel::MAX_HEAD_YAW
    }

    fn move_control_tick(
        &self,
        cx: &mut crate::entity::mob::MobCtx<'_>,
        moves: &mut crate::entity::ai::control::MoveControl,
        jump: &mut crate::entity::ai::control::JumpControl,
        nav_done: bool,
    ) -> bool {
        let _ = (jump, nav_done);
        super::camel::move_control_tick(cx, moves);
        false
    }

    fn is_food(&self, item: ItemId) -> bool {
        super::camel::is_food(item)
    }

    fn can_attack(
        &self,
        cx: &crate::entity::mob::MobCtx<'_>,
        target: &crate::entity::ai::LivingFacts,
    ) -> bool {
        crate::entity::ai::targeting::can_attack(cx, target)
    }

    fn remove_when_far_away(
        &self,
        species: &Species,
        named: bool,
        tick_count: i32,
    ) -> Option<bool> {
        let _ = (species, named, tick_count);
        Some(false)
    }

    fn can_use_saddle(&self, mob: &crate::entity::mob::Mob) -> bool {
        super::camel::can_use_saddle(mob)
    }

    fn player_controls(&self, mob: &crate::entity::mob::Mob, hands: &[ItemId]) -> bool {
        let _ = hands;
        super::camel::player_controls(mob)
    }

    fn tick_ridden(&self, cx: &mut crate::entity::mob::MobCtx<'_>, rider: i32) {
        super::camel::tick_ridden(cx, rider);
    }

    fn can_jump(&self, mob: &crate::entity::mob::Mob) -> bool {
        super::camel::can_jump(mob)
    }

    fn handle_start_jump(&self, cx: &mut crate::entity::mob::MobCtx<'_>) {
        super::camel::handle_start_jump(cx);
    }

    fn handle_stop_jump(&self, cx: &mut crate::entity::mob::MobCtx<'_>) {
        super::camel::handle_stop_jump(cx);
    }

    fn can_mate(&self, cx: &crate::entity::mob::MobCtx<'_>, partner: i32) -> bool {
        super::camel::can_mate(cx, partner)
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = super::camel::KEYS;

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &CamelData, synched: &mut SynchedData) {
    super::camel::sync_data(type_id, &data.camel, synched);
}
