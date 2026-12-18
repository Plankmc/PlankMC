//! `minecraft:zombie_horse` (M11d HC): the undead horse a zombie rides.
//!
//! **Attributes**: `ZombieHorse.randomizeAttributes` draws six doubles from the level random:
//! the jump strength (`0.5 + d × 1/15` three times) first, then the movement speed
//! (`(9 + d + d + d) / 42.16F`).
//!
//! **Jockey** (`finalizeSpawn`): a natural zombie horse creates a zombie at its position,
//! finalizes it with the same difficulty and reason, gives it an iron spear and lets it ride.
//! The rider's own random is unseeded in vanilla, so Plank runs its construction and
//! finalize on a scratch entity random and leaves the horse's `E` untouched.
//!
//! **Rules**: it never falls in love, it is removed when far away, it can be leashed, its
//! food is `#minecraft:zombie_horse_food`, and using it makes it persistent.

use plank_nbt::Compound;

use super::abstract_horse::{self, HorseData};
use crate::entity::data::SynchedData;

/// `ZombieHorse`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ZombieHorseData {
    /// `AbstractHorse`'s fields.
    pub horse: HorseData,
}

impl ZombieHorseData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.horse.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        self.horse.save(out);
    }
}

/// `ZombieHorse`'s hooks: HC overrides only the hooks it implements.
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
        let _ = yaw;
        finalize(fin, group, pos);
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
        type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        crate::entity::mob::placement::monster_rule(world, type_id, reason, pos, l)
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
        super::cow::item_tagged(item, "minecraft:zombie_horse_food")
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

    fn remove_when_far_away(
        &self,
        _species: &super::super::species::Species,
        _named: bool,
        _tick_count: i32,
    ) -> Option<bool> {
        Some(true)
    }

    fn get_breed_offspring(
        &self,
        cx: &mut super::super::MobCtx<'_>,
        _partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        let Some(type_id) = crate::entity::types::type_id("minecraft:zombie_horse") else {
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
    "SaddleItem",
    "ArmorItem",
];

/// The synched values the record decides.
pub fn sync_data(type_id: i32, data: &ZombieHorseData, synched: &mut SynchedData) {
    crate::entity::mob::kinds::horse::sync_data(type_id, &data.horse, synched);
}

/// `generateZombieHorseJumpStrength`: `0.5 + d × 1/15` three times.
pub fn generate_jump_strength(random: &mut dyn crate::loot::random::RandomSource) -> f64 {
    0.5 + random.next_double() * 0.066_666_666_666_666_67
        + random.next_double() * 0.066_666_666_666_666_67
        + random.next_double() * 0.066_666_666_666_666_67
}

/// `generateZombieHorseSpeed`: `(9 + d + d + d) / 42.16F` (the float widened).
pub fn generate_speed(random: &mut dyn crate::loot::random::RandomSource) -> f64 {
    (9.0 + random.next_double() + random.next_double() + random.next_double())
        / f64::from(42.16_f32)
}

/// `ZombieHorse.finalizeSpawn`: the natural zombie jockey first, then the horse's group data,
/// the jump and speed draws, the ageable part and `Mob`'s.
pub(crate) fn finalize(
    fin: &mut crate::entity::mob::spawn::Finalize<'_, '_>,
    group: &mut crate::entity::mob::spawn::SpawnGroupData,
    pos: plank_types::Vec3,
) {
    use crate::entity::mob::spawn::AgeableGroup;
    if fin.reason == crate::hooks::SpawnReason::Natural {
        spawn_zombie_jockey(fin, pos);
    }
    if group.ageable.is_none() {
        group.ageable = Some(AgeableGroup {
            baby_chance: 0.2,
            ..AgeableGroup::default()
        });
    }
    let (random, mob) = fin.level_and_mob();
    let jump = generate_jump_strength(random);
    let speed = generate_speed(random);
    mob.living
        .attributes
        .set_base(abstract_horse::names::JUMP_STRENGTH, jump);
    mob.living
        .attributes
        .set_base(abstract_horse::names::MOVEMENT_SPEED, speed);
    fin.ageable(group);
    fin.mob_part();
}

/// The natural jockey: a zombie with an iron spear, finalized on a scratch entity random
/// (vanilla's unseeded rider random) and waiting to ride the horse.
fn spawn_zombie_jockey(
    fin: &mut crate::entity::mob::spawn::Finalize<'_, '_>,
    pos: plank_types::Vec3,
) {
    use plank_items::components::equippable::EquipmentSlot;

    use crate::entity::EntityKind;
    use crate::entity::mob::spawn;
    use crate::util::java_random::JavaRandom;

    let Some(zombie_type) = crate::entity::types::type_id("minecraft:zombie") else {
        return;
    };
    let saved = std::mem::replace(&mut fin.world.context().entity_random, JavaRandom::new(0));
    let mut zombie = spawn::create(fin.world, zombie_type, pos);
    spawn::finalize_with(
        fin.world,
        &mut zombie,
        crate::hooks::SpawnReason::Natural,
        &mut spawn::SpawnGroupData::default(),
        fin.difficulty,
    );
    fin.world.context().entity_random = saved;
    if let EntityKind::Mob(mob) = &mut zombie.kind
        && let Some(spear) = plank_items::ItemId::from_name("minecraft:iron_spear")
    {
        mob.mob.equipment.set(
            EquipmentSlot::Mainhand,
            plank_items::ItemStack::of(spear, 1),
        );
    }
    zombie.base.vehicle = Some(fin.id);
    fin.world.context().mob_tick.jockey_riders.push(zombie);
}

/// `ZombieHorse.registerGoals`: the abstract horse's goals, then `addBehaviourGoals` (float
/// and tempt with `#zombie_horse_food`).
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, _type_id: i32) {
    use crate::entity::ai::goal::GoalKind;
    use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, TemptGoal};
    use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
    use crate::entity::ai::goal::movement::{FloatGoal, RandomStrollGoal};
    use crate::entity::ai::goal::target::EntityClass;
    use crate::entity::mob::kinds::horse::goals::{
        HorseGoal, RandomStandGoal, RunAroundLikeCrazyGoal,
    };
    let float = FloatGoal::new(&mut ai.navigation);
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
    goals.add(0, GoalKind::Float(float));
    goals.add(
        3,
        GoalKind::Tempt(TemptGoal::for_tag(
            1.25,
            "minecraft:zombie_horse_food",
            false,
        )),
    );
}

/// `mobInteract`: using it makes it persistent, then the abstract horse's rules.
pub fn interact(
    cx: &mut super::super::MobCtx<'_>,
    player: i32,
    hand: crate::interaction::place_context::Hand,
) -> crate::interaction::use_on::InteractionResult {
    cx.mob_mut().mob.persistence_required = true;
    crate::entity::mob::kinds::horse::interact(cx, player, hand)
}

/// `ZombieHorse`'s sound set: the zombie horse's ambient, hurt and death, the horse's step.
pub fn sounds() -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    MobSoundSet {
        ambient: sound_id("minecraft:entity.zombie_horse.ambient"),
        hurt: sound_id("minecraft:entity.zombie_horse.hurt"),
        death: sound_id("minecraft:entity.zombie_horse.death"),
        step: sound_id("minecraft:entity.horse.step"),
    }
}
