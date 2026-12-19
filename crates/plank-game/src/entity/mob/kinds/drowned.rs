//! `minecraft:drowned` (M11c1 ZF): the zombie of the water.
//!
//! **Goals** ([`register_goals`]): the zombie's turtle egg attack 4, look at player 8, random
//! look 8, then go to water 1 (by day, out of water: ten `E` tries for a water block), trident
//! attack 2 (a ranged attack, speed 1, interval 40, radius 10, only with a trident in the main
//! hand: aggressive and using the item while it runs), attack 2 (the zombie attack, only for an
//! acceptable target), go to beach 5 (`MoveToBlockGoal` with range 8 and height 2: at night, in
//! water, at most 3 below the sea level; a standable block with two air blocks above), swim up 6
//! (at night in water more than 2 below the sea level: towards the sea level minus one), stroll
//! 7; targets: hurt by 1 (not by drowned, alerting the drowned around but zombified piglins),
//! players 2 (an acceptable target, [`ok_target`]), villagers 3 (Spigot's
//! `zombie-aggressive-towards-villager`), iron golems 3, axolotls 3, baby turtles 5. A target
//! is acceptable at night or when it is in water.
//!
//! **Swimming**: it wants to swim while searching for land or while its target is in water;
//! under water it then swims (the shared swimming flag), its own move control pushes it towards
//! the wanted position (with a lift when the target is above or it searches land) and its travel
//! in water is the fish's (`moveRelative(0.01)`, the move, ×0.9). Out of that, a mob in the air
//! sinks by 0.008 more and the default move control runs. Its navigation is the amphibious one
//! with a water malus of 0.
//!
//! **Trident** ([`throw_trident`]): a thrown trident owned by the drowned (its own trident
//! copied, the held one is kept), aimed at a third of the target's height raised by 0.2 × the
//! horizontal distance, power 1.6 and the difficulty's inaccuracy (`14 − 4 × difficulty`);
//! Paper's `projectile.launch`, then `entity.drowned.shoot`.
//!
//! **Spawning** ([`check_spawn_rules`]): water below (spawners excepted), then not peaceful,
//! dark enough (`L`) and water at the position; natural spawns pass 1 in 15 in a
//! `#more_frequent_drowned_spawns` biome, else 1 in 40 more than 5 below the sea level.
//! `finalizeSpawn`: the zombie's (with its own equipment: `L.nextFloat() > 0.9`,
//! then `nextInt(16)` below 10 a trident, else a fishing rod), then 3% a nautilus shell in the
//! off hand (a guaranteed drop), then for a natural spawn (no structure reason yet) holding a
//! trident `L.nextFloat() < 0.5`, not a baby, outside the frequent biomes: a zombie nautilus jockey
//! (spawned once the nautilus is simulated; until then only the roll is drawn).
//!
//! It does not convert in water; the zombie's drowning tracker turns a zombie into a drowned
//! (level event 1040, reason `DROWNED`).
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::ZombieData;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl, MoveOperation, rotlerp};
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
use crate::entity::ai::goal::movement::RandomStrollGoal;
use crate::entity::ai::goal::ranged::RangedAttackGoal;
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::goal::{Flags, GoalKind, JUMP, LOOK, MOVE, reduced_tick_delay};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::physics::shapes::CollisionContext;
use crate::hooks::{Decision, ProjectileLaunch, SpawnReason};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Drowned`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrownedData {
    /// The zombie fields.
    pub zombie: ZombieData,
    /// `searchingForLand` (not saved).
    pub searching_for_land: bool,
    /// `isInWater` at the last step (the water sounds read it).
    pub in_water: bool,
}

impl DrownedData {
    /// `readAdditionalSaveData`: the zombie's.
    pub fn load(&mut self, nbt: &Compound) {
        super::zombie::load_data_with(&mut self.zombie, nbt, false, true);
    }

    /// `addAdditionalSaveData`: the zombie's.
    pub fn save(&self, out: &mut Compound) {
        super::zombie::save_data_with(&self.zombie, out, false, true);
    }
}

/// The NBT keys the kind's codec owns (the zombie's are in the species keys).
pub const KEYS: &[&str] = &[];

fn data(mob: &Mob) -> Option<&DrownedData> {
    match &mob.species {
        super::super::species::Species::Drowned(data) => Some(data),
        _ => None,
    }
}

fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut DrownedData> {
    match &mut cx.mob_mut().species {
        super::super::species::Species::Drowned(data) => Some(data),
        _ => None,
    }
}

fn set_searching_for_land(cx: &mut MobCtx<'_>, searching: bool) {
    if let Some(data) = data_mut(cx) {
        data.searching_for_land = searching;
    }
}

/// `isInWater` of a living entity: a stored mob's fluid pass, else water touching the box
/// shrunk by 0.001 (a player).
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor and Mth.ceil")]
fn entity_in_water(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    let aabb = match entity {
        EntityRef::Stored(id) => {
            return world
                .context_ref()
                .entities
                .get(id)
                .is_some_and(|e| e.base.physics.in_water);
        }
        EntityRef::Player(id) => match world.players().iter().find(|p| p.entity_id == id) {
            Some(player) => player.bounding_box,
            None => return false,
        },
    };
    let d = 0.001;
    let (x0, y0, z0) = (aabb[0] + d, aabb[1] + d, aabb[2] + d);
    let (x1, y1, z1) = (aabb[3] - d, aabb[4] - d, aabb[5] - d);
    for x in x0.floor() as i32..x1.ceil() as i32 {
        for y in y0.floor() as i32..y1.ceil() as i32 {
            for z in z0.floor() as i32..z1.ceil() as i32 {
                let pos = BlockPos::new(x, y, z);
                let fluid = crate::fluids::state::fluid_at(world, pos);
                if fluid.is_water() && f64::from(y) + f64::from(fluid.height(world, pos)) >= y0 {
                    return true;
                }
            }
        }
    }
    false
}

/// `Drowned.wantsToSwim` of the stored drowned `id`: searching for land, or its target is in
/// water.
fn wants_to_swim(world: &dyn BlockWorld, id: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    if data(mob).is_some_and(|data| data.searching_for_land) {
        return true;
    }
    mob.mob
        .target
        .is_some_and(|target| entity_in_water(world, target))
}

/// Whether the stored drowned `id` swims: under water (its eyes) and wanting to swim (the
/// travel in water and the swimming flag of `updateSwimming`).
pub fn swims(world: &dyn BlockWorld, id: i32) -> bool {
    // Only the drowned sets the swimming flag this way: every mob with a target in water
    // "wants to swim", so the species is part of the rule.
    let is_drowned = world.context_ref().entities.get(id).is_some_and(|entity| {
        matches!(&entity.kind,
            crate::entity::EntityKind::Mob(mob)
                if matches!(mob.species, crate::entity::mob::species::Species::Drowned(_)))
    });
    is_drowned
        && crate::entity::physics::fluid::eyes_in_water(world, EntityRef::Stored(id))
        && wants_to_swim(world, id)
}

/// `Drowned.okTarget`: at night, or a target in water.
pub fn ok_target(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    !crate::entity::ai::goal::movement::is_bright_outside(cx)
        || entity_in_water(cx.world.as_dyn(), target.entity)
}

/// The trident item.
fn trident() -> Option<ItemId> {
    ItemId::from_name("minecraft:trident")
}

fn holds_trident(cx: &MobCtx<'_>) -> bool {
    trident().is_some_and(|t| cx.mob().item_id(EquipmentSlot::Mainhand) == t)
}

/// `Drowned.populateDefaultEquipmentSlots` (no armour): `L.nextFloat() > 0.9`, then
/// `nextInt(16)` below 10 a trident, else a fishing rod.
pub(crate) fn populate_equipment(fin: &mut Finalize<'_, '_>) {
    if fin.l().next_float() > 0.9 {
        let item = if fin.l().next_int_bounded(16) < 10 {
            "minecraft:trident"
        } else {
            "minecraft:fishing_rod"
        };
        fin.equip(EquipmentSlot::Mainhand, item);
    }
}

/// Whether the biome at `pos` is in `#more_frequent_drowned_spawns`.
fn frequent_biome(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let biome = crate::environment::biome_zoom::biome_at(world, pos);
    plank_data::tags::registry_tag(
        "minecraft:worldgen/biome",
        "minecraft:more_frequent_drowned_spawns",
    )
    .is_some_and(|tag| tag.contains(biome))
}

/// `registerGoals`: see the module documentation.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::zombie::register_base_goals(ai);
    let goals = &mut ai.goals;
    goals.add(1, GoalKind::Drowned(DrownedGoal::GoToWater(GoToWater::NEW)));
    goals.add(
        2,
        GoalKind::Drowned(DrownedGoal::TridentAttack(TRIDENT_ATTACK)),
    );
    goals.add(2, GoalKind::Drowned(DrownedGoal::Attack(ATTACK)));
    goals.add(5, GoalKind::Drowned(DrownedGoal::GoToBeach(GoToBeach::NEW)));
    goals.add(6, GoalKind::Drowned(DrownedGoal::SwimUp(SwimUp::NEW)));
    goals.add(7, GoalKind::RandomStroll(RandomStrollGoal::new(1.0)));
    let targets = &mut ai.targets;
    let zombified_piglin = crate::entity::types::type_id("minecraft:zombified_piglin");
    targets.add(
        1,
        GoalKind::HurtByTarget(
            HurtByTargetGoal::new(vec![EntityClass::Exact(type_id)])
                .alert_others(zombified_piglin.into_iter().collect()),
        ),
    );
    targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Player,
            10,
            true,
            false,
            TargetSelector::DrownedOkTarget,
        )),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::AbstractVillager,
            false,
        )),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::IronGolem,
            true,
        )),
    );
    if let Some(axolotl) = crate::entity::types::type_id("minecraft:axolotl") {
        targets.add(
            3,
            GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
                EntityClass::Exact(axolotl),
                true,
            )),
        );
    }
    targets.add(
        5,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::new(
            EntityClass::Turtle,
            10,
            true,
            false,
            TargetSelector::TurtleBabyOnLand,
        )),
    );
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: see the module documentation.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    fin.zombie(group, pos, yaw);
    if fin.mob.mob.equipment.get(EquipmentSlot::Offhand).is_empty() && fin.l().next_float() < 0.03 {
        fin.equip(EquipmentSlot::Offhand, "minecraft:nautilus_shell");
        fin.mob.mob.drop_chances.set(EquipmentSlot::Offhand, 2.0);
    }
    let reason = fin.reason;
    // Vanilla's `STRUCTURE` reason (persistent nautilus) has no Plank reason yet.
    if reason == SpawnReason::Natural
        && trident().is_some_and(|t| fin.mob.item_id(EquipmentSlot::Mainhand) == t)
        && fin.l().next_float() < 0.5
        && !fin.mob.is_baby()
    {
        #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of the position")]
        let block = BlockPos::new(
            pos.x.floor() as i32,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        );
        if !frequent_biome(&*fin.world, block) {
            nautilus_jockey(fin, pos, yaw);
        }
    }
}

/// The zombie nautilus the drowned rides (`JOCKEY`), once the nautilus is simulated: created
/// at the drowned with its yaw, finalized with the drowned's reason and level random, ridden
/// and added.
fn nautilus_jockey(fin: &mut Finalize<'_, '_>, pos: Vec3, yaw: f32) {
    let Some(nautilus_type) = crate::entity::types::type_id("minecraft:zombie_nautilus") else {
        return;
    };
    if !super::super::species::Species::for_type(nautilus_type).has_runtime_codec() {
        return;
    }
    let mut nautilus = super::super::spawn::create(fin.world, nautilus_type, pos);
    nautilus.base.yaw = yaw;
    nautilus.base.pitch = 0.0;
    let (difficulty, reason) = (fin.difficulty, fin.reason);
    let mut group = SpawnGroupData::default();
    match fin.level.as_deref_mut() {
        Some(level) => super::super::spawn::finalize_with_random(
            fin.world,
            &mut nautilus,
            reason,
            &mut group,
            difficulty,
            level,
        ),
        None => super::super::spawn::finalize_with(
            fin.world,
            &mut nautilus,
            reason,
            &mut group,
            difficulty,
        ),
    }
    nautilus.base.passenger_ids.push(fin.id);
    let nautilus_id = nautilus.base.id;
    fin.vehicle = Some(nautilus_id);
    if super::super::spawn::add_mob(fin.world, nautilus, SpawnReason::Jockey).is_none() {
        fin.vehicle = None;
        fin.discarded = true;
    }
}

/// The synched values the record decides (none of its own).
pub fn sync_data(type_id: i32, data: &DrownedData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

/// `Drowned.checkDrownedSpawnRules`: see the module documentation.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = type_id;
    let spawner = matches!(reason, SpawnReason::Spawner | SpawnReason::TrialSpawner);
    let water = |pos: BlockPos| crate::fluids::state::fluid_at(world, pos).is_water();
    if !water(BlockPos::new(pos.x, pos.y - 1, pos.z)) && !spawner {
        return false;
    }
    let can_spawn = world.context_ref().environment.difficulty != 0
        && (reason == SpawnReason::TrialSpawner
            || super::super::placement::dark_enough(world, pos, l))
        && (spawner || water(pos));
    if !can_spawn || (!spawner && reason != SpawnReason::Reinforcements) {
        if frequent_biome(world, pos) {
            l.next_int_bounded(15) == 0 && can_spawn
        } else {
            l.next_int_bounded(40) == 0
                && pos.y < world.context_ref().environment.sea_level - 5
                && can_spawn
        }
    } else {
        true
    }
}

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: `updateSwimming` (the shared
/// swimming flag, bit 4) and the in-water cache of the sounds.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let in_water = cx.base().physics.in_water;
    let swimming = !cx.mob().mob.no_ai && swims(cx.world.as_dyn(), cx.id);
    if let Some(data) = data_mut(cx) {
        data.in_water = in_water;
    }
    let type_id = cx.type_id();
    let Some(slot) = index(type_id, "DATA_SHARED_FLAGS_ID") else {
        return;
    };
    let base = cx.base_mut();
    let old = match base.data.get(slot) {
        Some(DataValue::Byte(flags)) => Some(*flags),
        _ => None,
    };
    let flags = old.unwrap_or(0);
    let flags = if swimming {
        flags | 0x10
    } else {
        flags & !0x10
    };
    if old.is_some() || flags != 0 {
        base.data.set(slot, DataValue::Byte(flags));
    }
}

/// The species part of `aiStep` (`Zombie.tick`'s tail): no drowning conversion, the living
/// flags.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    // The drowned does not convert in water, only when freezing (into a zombie).
    super::zombie::tick_freezing(cx);
    if cx.entity().is_some() {
        super::skeleton::sync_living_flags(cx);
    }
}

/// The species part of `tick` before the living tick: `true` when the mob left the level.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let _ = cx;
    false
}

/// The species part of `tick` after the living tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one: the zombie's reinforcements.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    super::zombie::on_hurt(cx, source, outcome);
}

/// The species part of `hurtServer` before the living one: `Some` answers the hurt.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = (world, id, source, amount);
    None
}

/// `mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// The mob's sound events (the water variants in water).
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let sound = super::zombie::sound;
    let wet = data(mob).is_some_and(|data| data.in_water);
    MobSoundSet {
        ambient: sound(if wet {
            "minecraft:entity.drowned.ambient_water"
        } else {
            "minecraft:entity.drowned.ambient"
        }),
        hurt: sound(if wet {
            "minecraft:entity.drowned.hurt_water"
        } else {
            "minecraft:entity.drowned.hurt"
        }),
        death: sound(if wet {
            "minecraft:entity.drowned.death_water"
        } else {
            "minecraft:entity.drowned.death"
        }),
        step: sound("minecraft:entity.drowned.step"),
    }
}

/// `getBaseExperienceReward`: the zombie's.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::zombie::experience_reward(cx)
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`: the trident throw ([`throw_trident`]).
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = power;
    throw_trident(cx.mob, target);
}

/// The drowned's trident throw at `target` (see the module documentation); the trident's
/// entity id, `None` when nothing was added.
pub fn throw_trident(cx: &mut MobCtx<'_>, target: EntityRef) -> Option<i32> {
    let (target_pos, target_height) = match target {
        EntityRef::Stored(id) => {
            let entity = cx.world.context_ref().entities.get(id)?;
            (entity.base.pos, f64::from(entity.base.height))
        }
        EntityRef::Player(_) => {
            let facts = cx.living(target)?;
            (facts.pos, facts.bounding_box[4] - facts.bounding_box[1])
        }
    };
    let held = cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).clone();
    let stack = if holds_trident(cx) {
        held.copy_with_count(1)
    } else {
        trident().map_or(ItemStack::EMPTY, |t| ItemStack::of(t, 1))
    };
    let pos = cx.base().pos;
    let eye = cx.eye_pos();
    let start = Vec3::new(
        pos.x,
        eye.y - f64::from(crate::interaction::shoot::EYE_OFFSET),
        pos.z,
    );
    let owner = cx.base().uuid;
    let difficulty = cx.environment().difficulty;
    let mut entity =
        crate::interaction::shoot::fresh_projectile(cx.world, "minecraft:trident", start, owner)?;
    if let Some(crate::entity::projectile::ProjectileKind::Trident(trident)) =
        crate::interaction::shoot::kind_mut(&mut entity)
    {
        trident.arrow.item = stack.clone();
        trident.foil_from_item = true;
        trident.arrow.pickup = crate::entity::projectile::Pickup::Disallowed;
    }
    let dx = target_pos.x - pos.x;
    let dy = target_pos.y + target_height * 0.333_333_333_333_333_3 - start.y;
    let dz = target_pos.z - pos.z;
    let distance = (dx * dx + dz * dz).sqrt();
    let direction = Vec3::new(
        dx,
        dy + distance
            * crate::entity::projectile::motion::trajectory_correction_factor(
                crate::entity::projectile::motion::ARROW_GRAVITY,
            ),
        dz,
    );
    crate::entity::projectile::shoot::shoot(
        &mut entity.base,
        &mut cx.world.context().entity_random,
        direction,
        1.6,
        crate::entity::mob::crossbow::uncertainty(difficulty),
    );
    let id = entity.base.id;
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let launch = ProjectileLaunch {
        projectile: id,
        projectile_type: "minecraft:trident",
        shooter: Some(EntityRef::Stored(cx.id)),
    };
    let added = if matches!(
        hooks.ask(|hooks| hooks.projectile_launch(scope, &launch)),
        Decision::Cancel
    ) {
        None
    } else {
        Some(crate::entity::projectile::shoot::spawn_projectile(
            cx.world,
            entity,
            None,
            Some(&stack),
        ))
    };
    let pitch = 1.0 / (cx.e().next_float() * 0.4 + 0.8);
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.drowned.shoot") {
        cx.sound(sound, 1.0, pitch);
    }
    added
}

/// Whether the drowned is on its swimming stroke: in the water and wanting to swim
/// (searching for land, or its target is in the water). This test gates everything
/// below, the lift included.
fn swimming(cx: &MobCtx<'_>) -> bool {
    let in_water = cx.base().physics.in_water;
    wants_to_swim(cx.world.as_dyn(), cx.id) && in_water
}

/// The dry tick's extra sink, applied only while airborne; the horizontal motion is
/// untouched.
fn dry_sink(cx: &mut MobCtx<'_>) {
    if !cx.base().on_ground {
        let base = cx.base_mut();
        base.motion = Vec3::new(base.motion.x, base.motion.y - 0.008, base.motion.z);
    }
}

/// Whether the drowned rises this tick: its target is above it, or it is searching for
/// land. The two are evaluated in that order.
fn rises(cx: &MobCtx<'_>) -> bool {
    let target_above = cx
        .target()
        .and_then(|target| cx.living(target))
        .is_some_and(|facts| facts.pos.y > cx.base().pos.y);
    let searching = data(cx.mob()).is_some_and(|data| data.searching_for_land);
    target_above || searching
}

/// The small upward nudge of a rising tick.
fn buoyant_nudge(cx: &mut MobCtx<'_>) {
    let base = cx.base_mut();
    base.motion = Vec3::new(base.motion.x, base.motion.y + 0.002, base.motion.z);
}

/// One swimming stroke, worked out before anything is written: the turned heading, the
/// eased pace, the gap to the wanted point and the unit vertical share of that gap.
struct SwimStroke {
    heading: f32,
    pace: f32,
    gap: Vec3,
    rise_share: f64,
}

/// Work out the stroke. The degree value narrows to a single-precision float before the
/// quarter turn comes off, the pace goal narrows before the eighth easing, and the
/// vertical share divides by the gap length: all pinned groupings.
#[allow(clippy::cast_possible_truncation, reason = "the narrowings are pinned")]
fn plan_stroke(cx: &MobCtx<'_>, moves: &MoveControl) -> SwimStroke {
    let here = cx.base().pos;
    let there = moves.wanted;
    let gap = Vec3::new(there.x - here.x, there.y - here.y, there.z - here.z);
    let span = (gap.x * gap.x + gap.y * gap.y + gap.z * gap.z).sqrt();
    let rise_share = gap.y / span;
    let wanted = (crate::util::mth::atan2(gap.z, gap.x) * 180.0 / f64::from(std::f32::consts::PI))
        as f32
        - 90.0;
    let heading = rotlerp(cx.base().yaw, wanted, 90.0);
    let goal = (moves.speed_modifier * cx.attribute("minecraft:movement_speed")) as f32;
    let current = cx.mob().mob.body.speed;
    let pace = current + 0.125 * (goal - current);
    SwimStroke {
        heading,
        pace,
        gap,
        rise_share,
    }
}

/// Write the stroke out: heading and body yaw, pace, then the motion terms in order
/// (raw horizontal gaps at 0.005, the normalised vertical at 0.1).
fn apply_stroke(cx: &mut MobCtx<'_>, stroke: &SwimStroke) {
    cx.base_mut().yaw = stroke.heading;
    cx.mob_mut().mob.body.body_yaw = stroke.heading;
    set_speed(cx, stroke.pace);
    let pace = f64::from(stroke.pace);
    let base = cx.base_mut();
    base.motion = Vec3::new(
        base.motion.x + pace * stroke.gap.x * 0.005,
        base.motion.y + pace * stroke.rise_share * 0.1,
        base.motion.z + pace * stroke.gap.z * 0.005,
    );
}

/// The swimming move control (see the module documentation): whether it ran instead of
/// the default move control. Dry, the drowned sinks a little and the default control
/// takes over; swimming, the lift lands before the idle check, and a moving tick
/// applies the stroke.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = jump;
    if !swimming(cx) {
        dry_sink(cx);
        return false;
    }
    if rises(cx) {
        buoyant_nudge(cx);
    }
    if moves.operation != MoveOperation::MoveTo || nav_done {
        set_speed(cx, 0.0);
        return true;
    }
    let stroke = plan_stroke(cx, moves);
    apply_stroke(cx, &stroke);
    true
}

/// `Mob.setSpeed`: the speed and the forward input.
fn set_speed(cx: &mut MobCtx<'_>, speed: f32) {
    let body = &mut cx.mob_mut().mob.body;
    body.speed = speed;
    body.zza = speed;
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base `Entity.thunderHit` until the kind has its own.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` of the stored mob `id`; the landing with a fall it made.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

/// `canStandOnFluid(fluid)`.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`'s damage at the tail of `aiStep`.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `setTarget` once the target changed.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `remove`, before the record leaves.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: `None` keeps the shared rule.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    None
}

/// `DrownedAttackGoal`'s zombie attack (speed 1, not following unseen targets).
const ATTACK: MeleeAttackGoal = MeleeAttackGoal {
    kind: MeleeKind::Zombie,
    speed: 1.0,
    follow_unseen: false,
    path: None,
    pathed_target: Vec3::ZERO,
    ticks_until_repath: 0,
    ticks_until_attack: 0,
    last_can_use_check: 0,
    raise_arm_ticks: 0,
    attack_interval: 20,
};

/// `DrownedTridentAttackGoal`'s ranged attack (speed 1, interval 40, radius 10), from the
/// normal constructor so a new field cannot get a wrong value.
const TRIDENT_ATTACK: RangedAttackGoal = RangedAttackGoal::with_intervals(1.0, 40, 40, 10.0);

/// `DrownedGoToWaterGoal`'s state.
#[derive(Debug, Clone, PartialEq)]
pub struct GoToWater {
    /// `wantedX`, `wantedY`, `wantedZ`.
    pub wanted: Vec3,
}

impl GoToWater {
    /// A fresh goal.
    pub const NEW: Self = Self { wanted: Vec3::ZERO };
}

/// `DrownedGoToBeachGoal`'s `MoveToBlockGoal` state (speed 1, range 8, height 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoToBeach {
    /// `nextStartTick`.
    pub next_start_tick: i32,
    /// `tryTicks`.
    pub try_ticks: i32,
    /// `maxStayTicks`.
    pub max_stay_ticks: i32,
    /// `blockPos`.
    pub block_pos: BlockPos,
    /// `reachedTarget`.
    pub reached_target: bool,
}

impl GoToBeach {
    /// A fresh goal.
    pub const NEW: Self = Self {
        next_start_tick: 0,
        try_ticks: 0,
        max_stay_ticks: 0,
        block_pos: BlockPos::new(0, 0, 0),
        reached_target: false,
    };
    const SEARCH_RANGE: i32 = 8;
    const VERTICAL_RANGE: i32 = 2;

    /// `isValidTarget`: two air blocks above a block an entity can stand on.
    fn is_valid_target(mob: &MobCtx<'_>, pos: BlockPos) -> bool {
        let world = mob.world.as_dyn();
        let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
        let above2 = BlockPos::new(pos.x, pos.y + 2, pos.z);
        if !plank_data::blocks::is_air(world.state(above))
            || !plank_data::blocks::is_air(world.state(above2))
        {
            return false;
        }
        let state = world.state(pos);
        let shape = crate::entity::physics::shapes::collision_shape_for(
            world,
            state,
            pos,
            &CollisionContext::empty(),
        );
        crate::blocks::support::is_face_full(&shape, plank_data::shapes::Face::Up)
    }

    /// `findNearestBlock`: rings of growing radius, layers `0, 1, -1, 2, -2`, inside the home.
    fn find_nearest_block(&mut self, mob: &MobCtx<'_>) -> bool {
        let origin = mob.base().block_pos();
        let mut y = 0;
        while y <= Self::VERTICAL_RANGE {
            for r in 0..Self::SEARCH_RANGE {
                let mut x = 0;
                while x <= r {
                    let mut z = if x < r && x > -r { r } else { 0 };
                    while z <= r {
                        let pos = BlockPos::new(origin.x + x, origin.y + y - 1, origin.z + z);
                        if crate::entity::ai::goal::target::within_home(mob, pos)
                            && Self::is_valid_target(mob, pos)
                        {
                            self.block_pos = pos;
                            return true;
                        }
                        z = if z > 0 { -z } else { 1 - z };
                    }
                    x = if x > 0 { -x } else { 1 - x };
                }
            }
            y = if y > 0 { -y } else { 1 - y };
        }
        false
    }

    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let found = if self.next_start_tick > 0 {
            self.next_start_tick -= 1;
            false
        } else {
            self.next_start_tick = reduced_tick_delay(200 + cx.mob.e().next_int(200));
            self.find_nearest_block(cx.mob)
        };
        found
            && !crate::entity::ai::goal::movement::is_bright_outside(cx.mob)
            && cx.mob.base().physics.in_water
            && cx.mob.base().pos.y >= f64::from(cx.mob.environment().sea_level - 3)
    }

    fn can_continue(&self, cx: &AiCx<'_, '_>) -> bool {
        self.try_ticks >= -self.max_stay_ticks
            && self.try_ticks <= 1200
            && Self::is_valid_target(cx.mob, self.block_pos)
    }

    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        set_searching_for_land(cx.mob, false);
        let BlockPos { x, y, z } = self.block_pos;
        let centre_east = f64::from(x) + 0.5;
        let top_y = f64::from(y + 1);
        let centre_north = f64::from(z) + 0.5;
        cx.nav
            .move_to_pos(cx.mob, centre_east, top_y, centre_north, 1.0);
        self.try_ticks = 0;
        // Draw order matters: the outer draw sizes the range of the stay draw.
        let outer_range = cx.mob.e().next_int(1200) + 1200;
        self.max_stay_ticks = cx.mob.e().next_int(outer_range) + 1200;
    }

    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let target = BlockPos::new(self.block_pos.x, self.block_pos.y + 1, self.block_pos.z);
        let pos = cx.mob.base().pos;
        let (dx, dy, dz) = (
            f64::from(target.x) + 0.5 - pos.x,
            f64::from(target.y) + 0.5 - pos.y,
            f64::from(target.z) + 0.5 - pos.z,
        );
        if dx * dx + dy * dy + dz * dz < 1.0 {
            self.reached_target = true;
            self.try_ticks -= 1;
        } else {
            self.reached_target = false;
            self.try_ticks += 1;
            if self.try_ticks % 40 == 0 {
                cx.nav.move_to_pos(
                    cx.mob,
                    f64::from(target.x) + 0.5,
                    f64::from(target.y),
                    f64::from(target.z) + 0.5,
                    1.0,
                );
            }
        }
    }
}

/// `DrownedSwimUpGoal`'s state (speed 1, towards the sea level minus one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwimUp {
    /// `stuck`.
    pub stuck: bool,
}

/// One swim-up tick's verdict, before it is applied to the goal.
enum UpwardStep {
    /// Nothing to do this tick.
    Rest,
    /// The search found no step: the goal is stuck.
    Stuck,
    /// Swim to this point.
    SwimTo(Vec3),
}

impl SwimUp {
    /// A fresh goal.
    pub const NEW: Self = Self { stuck: false };

    fn can_use(cx: &AiCx<'_, '_>) -> bool {
        !crate::entity::ai::goal::movement::is_bright_outside(cx.mob)
            && cx.mob.base().physics.in_water
            && cx.mob.base().pos.y < f64::from(cx.mob.environment().sea_level - 2)
    }

    /// `closeToNextPos`: the path's target within 2 blocks (its corner).
    fn close_to_next_pos(cx: &AiCx<'_, '_>) -> bool {
        let Some(target) = cx.nav.path().map(|path| path.target) else {
            return false;
        };
        let pos = cx.mob.base().pos;
        let (dx, dy, dz) = (
            f64::from(target.x) - pos.x,
            f64::from(target.y) - pos.y,
            f64::from(target.z) - pos.z,
        );
        dx * dx + dy * dy + dz * dz < 4.0
    }

    /// Work out this tick's step up: rest while at the surface or while the
    /// navigation still has work far away, stuck when the search finds nothing.
    fn upward_step(cx: &mut AiCx<'_, '_>) -> UpwardStep {
        let surface_y = f64::from(cx.mob.environment().sea_level - 1);
        let feet = cx.mob.base().pos;
        if feet.y >= surface_y {
            return UpwardStep::Rest;
        }
        // The close test runs only when the navigation is not done.
        if !cx.nav.is_done() && !Self::close_to_next_pos(cx) {
            return UpwardStep::Rest;
        }
        let towards_surface = Vec3::new(feet.x, surface_y, feet.z);
        match crate::entity::ai::random_pos::default_pos_towards(
            cx.mob,
            &*cx.nav,
            4,
            8,
            towards_surface,
            std::f64::consts::FRAC_PI_2,
        ) {
            Some(step) => UpwardStep::SwimTo(step),
            None => UpwardStep::Stuck,
        }
    }

    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match Self::upward_step(cx) {
            UpwardStep::Rest => {}
            UpwardStep::Stuck => self.stuck = true,
            UpwardStep::SwimTo(step) => {
                cx.nav.move_to_pos(cx.mob, step.x, step.y, step.z, 1.0);
            }
        }
    }
}

/// The kind's own goals.
#[derive(Debug, Clone, PartialEq)]
pub enum DrownedGoal {
    /// `DrownedAttackGoal`.
    Attack(MeleeAttackGoal),
    /// `DrownedGoToBeachGoal`.
    GoToBeach(GoToBeach),
    /// `DrownedGoToWaterGoal`.
    GoToWater(GoToWater),
    /// `DrownedSwimUpGoal`.
    SwimUp(SwimUp),
    /// `DrownedTridentAttackGoal`.
    TridentAttack(RangedAttackGoal),
}

impl DrownedGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::Attack(ATTACK),
        Self::GoToBeach(GoToBeach::NEW),
        Self::GoToWater(GoToWater::NEW),
        Self::SwimUp(SwimUp::NEW),
        Self::TridentAttack(TRIDENT_ATTACK),
    ];

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Attack(_) | Self::TridentAttack(_) => MOVE | LOOK,
            Self::GoToBeach(_) => MOVE | JUMP,
            Self::GoToWater(_) => MOVE,
            Self::SwimUp(_) => 0,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Attack(_) => "DrownedAttackGoal",
            Self::GoToBeach(_) => "DrownedGoToBeachGoal",
            Self::GoToWater(_) => "DrownedGoToWaterGoal",
            Self::SwimUp(_) => "DrownedSwimUpGoal",
            Self::TridentAttack(_) => "DrownedTridentAttackGoal",
        }
    }

    /// Whether the drowned's target is acceptable ([`ok_target`]).
    fn target_ok(cx: &AiCx<'_, '_>) -> bool {
        cx.mob
            .target()
            .and_then(|target| cx.mob.living(target))
            .is_some_and(|facts| ok_target(cx.mob, &facts))
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Attack(goal) => goal.can_use(cx) && Self::target_ok(cx),
            Self::GoToBeach(goal) => goal.can_use(cx),
            Self::GoToWater(goal) => goal.can_use(cx),
            Self::SwimUp(_) => SwimUp::can_use(cx),
            Self::TridentAttack(goal) => goal.can_use(cx) && holds_trident(cx.mob),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Attack(goal) => goal.can_continue(cx) && Self::target_ok(cx),
            Self::GoToBeach(goal) => goal.can_continue(cx),
            Self::GoToWater(_) => !cx.nav.is_done(),
            Self::SwimUp(goal) => SwimUp::can_use(cx) && !goal.stuck,
            Self::TridentAttack(goal) => {
                // `RangedAttackGoal.canContinueToUse` with the drowned's `canUse`.
                if goal.can_use(cx) && holds_trident(cx.mob) {
                    return true;
                }
                let alive = goal
                    .target
                    .and_then(|target| cx.mob.living(target))
                    .is_some_and(|facts| facts.alive);
                alive && !cx.nav.is_done()
            }
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => goal.start(cx),
            Self::GoToBeach(goal) => goal.start(cx),
            Self::GoToWater(goal) => {
                let wanted = goal.wanted;
                cx.nav
                    .move_to_pos(cx.mob, wanted.x, wanted.y, wanted.z, 1.0);
            }
            Self::SwimUp(goal) => {
                set_searching_for_land(cx.mob, true);
                goal.stuck = false;
            }
            Self::TridentAttack(goal) => {
                goal.start(cx);
                crate::entity::ai::goal::combat::set_aggressive(cx.mob, true);
                let stack = cx
                    .mob
                    .mob()
                    .mob
                    .equipment
                    .get(EquipmentSlot::Mainhand)
                    .clone();
                let duration = crate::interaction::item_use::use_duration(&stack).unwrap_or(0);
                cx.mob.mob_mut().living.use_state.start(
                    crate::interaction::place_context::Hand::Main,
                    stack,
                    duration,
                );
            }
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => goal.stop(cx),
            Self::GoToBeach(_) | Self::GoToWater(_) => {}
            Self::SwimUp(_) => set_searching_for_land(cx.mob, false),
            Self::TridentAttack(goal) => {
                goal.stop(cx);
                cx.mob.mob_mut().living.use_state.stop();
                crate::entity::ai::goal::combat::set_aggressive(cx.mob, false);
            }
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Attack(goal) => goal.tick(cx),
            Self::GoToBeach(goal) => goal.tick(cx),
            Self::GoToWater(_) => {}
            Self::SwimUp(goal) => goal.tick(cx),
            Self::TridentAttack(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::Attack(goal) => goal.requires_update_every_tick(),
            Self::TridentAttack(goal) => goal.requires_update_every_tick(),
            Self::GoToBeach(_) => true,
            Self::GoToWater(_) | Self::SwimUp(_) => false,
        }
    }
}

impl GoToWater {
    /// `canUse`: by day, out of water, a water block among ten `E` tries around the mob.
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !crate::entity::ai::goal::movement::is_bright_outside(cx.mob) {
            return false;
        }
        if cx.mob.base().physics.in_water {
            return false;
        }
        let origin = cx.mob.base().block_pos();
        for _ in 0..10 {
            let dx = cx.mob.e().next_int(20) - 10;
            let dy = 2 - cx.mob.e().next_int(8);
            let dz = cx.mob.e().next_int(20) - 10;
            let pos = BlockPos::new(origin.x + dx, origin.y + dy, origin.z + dz);
            let state = cx.mob.world.state(pos);
            if crate::blocks::families::state::name(state) == "minecraft:water" {
                self.wanted = Vec3::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                );
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
#[path = "zf_tests.rs"]
mod tests;
