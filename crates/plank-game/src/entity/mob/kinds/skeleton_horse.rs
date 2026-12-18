//! `minecraft:skeleton_horse` (M11d HC): the undead horse of the skeleton trap.
//!
//! **Data**: the horse base plus the trap flag and its time (`SkeletonTrap`,
//! `SkeletonTrapTime`). A trap horse is tamed by the trap, not by items: [`interact`] passes
//! unless it is already tamed.
//!
//! **Attributes**: `SkeletonHorse.randomizeAttributes` draws only the jump strength (three
//! doubles) from the level random; the maximum health (15) and speed (0.2) are the type's.
//!
//! **Trap** ([`trap`]): while trapped, a player within ten blocks triggers the ambush (a
//! visual lightning bolt, a skeleton rider and three skeleton horses); `SkeletonTrapTime`
//! grows every tick and the horse is discarded at [`trap::TRAP_MAX_LIFE`] unless its
//! persistence is required.

use plank_nbt::Compound;

use super::abstract_horse::{self, HorseData};
use crate::entity::data::SynchedData;

/// `SkeletonHorse`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SkeletonHorseData {
    /// `AbstractHorse`'s fields.
    pub horse: HorseData,
    /// `isTrap()`: the lightning trap is armed.
    pub is_trap: bool,
    /// `trapTime`: ticks spent trapped.
    pub trap_time: i32,
}

impl SkeletonHorseData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.horse.load(nbt);
        self.is_trap = nbt.boolean("SkeletonTrap").unwrap_or(false);
        self.trap_time = nbt.int("SkeletonTrapTime").unwrap_or(0);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        self.horse.save(out);
        out.insert("SkeletonTrap", self.is_trap);
        out.insert("SkeletonTrapTime", self.trap_time);
    }
}

/// `SkeletonHorse`'s hooks: HC overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn player_controls(&self, mob: &super::super::Mob, _hands: &[plank_items::ItemId]) -> bool {
        super::abstract_horse::player_controls(mob)
    }
    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut crate::entity::mob::spawn::Finalize<'_, '_>,
        group: &mut crate::entity::mob::spawn::SpawnGroupData,
        pos: plank_types::Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        finalize(fin, group);
    }

    fn interact(
        &self,
        cx: &mut super::super::MobCtx<'_>,
        player: i32,
        hand: crate::interaction::place_context::Hand,
    ) -> crate::interaction::use_on::InteractionResult {
        interact(cx, player, hand)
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
        ai_step(cx);
    }

    fn post_tick(&self, cx: &mut super::super::MobCtx<'_>) {
        crate::entity::mob::kinds::horse::post_tick(cx);
        trap::tick(cx);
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
        let Some(type_id) = crate::entity::types::type_id("minecraft:skeleton_horse") else {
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
    "SkeletonTrap",
    "SkeletonTrapTime",
    "SaddleItem",
    "ArmorItem",
];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &SkeletonHorseData, synched: &mut SynchedData) {
    crate::entity::mob::kinds::horse::sync_data(type_id, &data.horse, synched);
}

/// Re-writes the synched horse flags of the skeleton horse in `cx` (the trap tames it).
pub fn sync_horse(cx: &mut super::super::MobCtx<'_>) {
    let type_id = cx.type_id();
    let horse = match &cx.mob().species {
        super::super::species::Species::SkeletonHorse(data) => Some(data.horse.clone()),
        _ => None,
    };
    if let Some(horse) = horse {
        crate::entity::mob::kinds::horse::sync_data(type_id, &horse, &mut cx.base_mut().data);
    }
}

/// `SkeletonHorse.registerGoals` through `AbstractHorse`'s, but `addBehaviourGoals` is empty:
/// no float, no mount panic, no tempt.
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, _type_id: i32) {
    use crate::entity::ai::goal::GoalKind;
    use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal};
    use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
    use crate::entity::ai::goal::movement::RandomStrollGoal;
    use crate::entity::ai::goal::target::EntityClass;
    use crate::entity::mob::kinds::horse::goals::{
        HorseGoal, RandomStandGoal, RunAroundLikeCrazyGoal,
    };
    let goals = &mut ai.goals;
    goals.add(
        1,
        GoalKind::Horse(HorseGoal::RunAroundLikeCrazy(RunAroundLikeCrazyGoal::new(
            1.2,
        ))),
    );
    goals.add(2, GoalKind::Breed(BreedGoal::new(1.0)));
    goals.add(4, GoalKind::FollowParent(FollowParentGoal::new(1.0)));
    goals.add(
        6,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(0.7)),
    );
    goals.add(
        7,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 6.0)),
    );
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
    goals.add(
        9,
        GoalKind::Horse(HorseGoal::RandomStand(RandomStandGoal::new())),
    );
}

/// `SkeletonHorse.finalizeSpawn` through `AbstractHorse`'s: the group data (`0.2` baby
/// chance), the jump draw only, the ageable part and `Mob`'s.
pub(crate) fn finalize(
    fin: &mut crate::entity::mob::spawn::Finalize<'_, '_>,
    group: &mut crate::entity::mob::spawn::SpawnGroupData,
) {
    use crate::entity::mob::spawn::AgeableGroup;
    if group.ageable.is_none() {
        group.ageable = Some(AgeableGroup {
            baby_chance: 0.2,
            ..AgeableGroup::default()
        });
    }
    let (random, mob) = fin.level_and_mob();
    let jump = abstract_horse::generate_jump_strength(random);
    mob.living
        .attributes
        .set_base(abstract_horse::names::JUMP_STRENGTH, jump);
    fin.ageable(group);
    fin.mob_part();
}

/// `SkeletonHorse.mobInteract`: an untamed skeleton horse passes to nothing; a tamed one
/// follows `AbstractHorse.mobInteract` — with no `fedFood` branch, so food on foot mounts
/// or equips instead of eating (a vehicle or a baby still passes to the `Animal` super).
pub fn interact(
    cx: &mut super::super::MobCtx<'_>,
    player: i32,
    hand: crate::interaction::place_context::Hand,
) -> crate::interaction::use_on::InteractionResult {
    let tamed = abstract_horse::with_horse(cx.mob(), HorseData::is_tamed).unwrap_or(false);
    if !tamed {
        // The official `PASS` ends the chain here (no `AbstractHorse` super for an
        // untamed skeleton horse); the no-super pass keeps the dispatcher's shared
        // `Animal` fallback out of it while the caller still sees a plain `Pass`.
        return crate::interaction::use_on::InteractionResult::PassNoSuper;
    }
    crate::entity::mob::kinds::horse::abstract_interact(cx, player, hand)
}

/// `aiStep`'s trap life: while trapped and not persistent, one tick of `SkeletonTrapTime`
/// then a discard at the maximum.
pub fn ai_step(cx: &mut super::super::MobCtx<'_>) {
    let persistent = cx.mob().mob.persistence_required;
    let discard = match &mut cx.mob_mut().species {
        super::super::species::Species::SkeletonHorse(data) if !persistent && data.is_trap => {
            data.trap_time += 1;
            data.trap_time >= trap::TRAP_MAX_LIFE
        }
        _ => false,
    };
    if discard {
        super::super::remove_mob(cx.world, cx.id, crate::entity::RemovalReason::Discarded);
    }
}

/// `SkeletonHorse`'s sound set: the skeleton horse's ambient, hurt and death, the horse's
/// step (the water variants are not differentiated).
pub fn sounds() -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    MobSoundSet {
        ambient: sound_id("minecraft:entity.skeleton_horse.ambient"),
        hurt: sound_id("minecraft:entity.skeleton_horse.hurt"),
        death: sound_id("minecraft:entity.skeleton_horse.death"),
        step: sound_id("minecraft:entity.horse.step"),
    }
}

pub mod trap;

#[cfg(test)]
mod tests;
