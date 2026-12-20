//! `minecraft:zombie` (M11a design §5 ZS, A8.1, M3.1): goals, door breaking, the baby
//! zombie, reinforcements, the drowned tracker; the parts the husk shares.
//!
//! **Goals** ([`register_goals`], insertion order): the turtle egg attack 4 (Paper's
//! `zombies-target-turtle-eggs`, on), look at player 8, random look 8, then
//! `addBehaviourGoals`: spear use 2, zombie attack 3, move through village 6, water-avoiding
//! stroll 7; targets hurt-by 1 (alerting other zombies except zombified piglins), player 2,
//! villager 3 (Spigot's `zombie-aggressive-towards-villager`, on), iron golem 3, baby turtle 5.
//!
//! **Doors** ([`sync_door_goal`], `setCanBreakDoors`): with a ground navigation, breaking doors
//! appends `BreakDoorGoal` at priority 1 (Paper's `door-breaking-difficulty`: hard) and lets
//! the navigation open doors; without, the flag is cleared. `finalizeSpawn`, a conversion and
//! the NBT set only the flag; the goal part runs when the mob is added
//! ([`super::super::spawn::on_added`]), before any goal could run, so the goal lands where
//! vanilla appends it.
//!
//! **Reinforcements** ([`on_hurt`], `Zombie.hurtServer`): after a hurt that went through, with
//! a target (the current one, else a living attacker), on hard, `E.nextFloat() <
//! spawn_reinforcements`: a zombie of the same type is created first (its constructor draws),
//! then up to 50 spots `x + nextInt(7, 40) × nextInt(−1, 1)` (likewise y and z: six `E` draws a
//! spot) are tried against the monster placement rule ([`spawn_position_ok`],
//! [`check_monster_spawn_rules`]: dark enough from `L`, a valid floor; the husk also needs the
//! sky), no live player within 7, an unobstructed box without collisions or liquid. The first
//! that passes gets the target (`REINFORCEMENT_TARGET`, the `entity.target` hook), its
//! `finalizeSpawn(REINFORCEMENT)` and its add (`entity.spawn` with `REINFORCEMENTS`); the
//! caller's `reinforcement_caller_charge` drops by 0.05 and the callee gets −0.05.
//!
//! Known differences: the placement rule knows the floors vanilla refuses or always accepts by
//! block name, the rest by a sturdy top face and light emission below 14.

use plank_data::physics::SupportType;
use plank_data::shapes::Face;
use plank_types::{BlockPos, Vec3};

use super::super::convert::{self, TrackerSpec};
use super::super::sounds::MobSoundSet;
use super::super::species::{Species, ZombieData};
use super::super::{Mob, MobCtx, scale_of, scaled_dimensions, spawn};
use crate::attribute::{AttributeModifier, Operation};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::block::RemoveBlockGoal;
use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind, SpearUseGoal};
use crate::entity::ai::goal::door::BreakDoorGoal;
use crate::entity::ai::goal::look::{LookAtPlayerGoal, RandomLookAroundGoal};
use crate::entity::ai::goal::movement::{MoveThroughVillageGoal, RandomStrollGoal};
use crate::entity::ai::goal::selector::GoalSelector;
use crate::entity::ai::goal::target::{
    EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal, TargetSelector,
};
use crate::entity::ai::{MobAi, Navigator};
use crate::entity::data::{DataValue, index};
use crate::entity::index::IndexEntry;
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::hooks::{Decision, EntityTarget, Observed, SpawnReason, TargetReason, TransformReason};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// `minecraft:spawn_reinforcements`.
const SPAWN_REINFORCEMENTS: &str = "minecraft:spawn_reinforcements";
/// `minecraft:movement_speed`.
const MOVEMENT_SPEED: &str = "minecraft:movement_speed";
/// `SPEED_MODIFIER_BABY_ID`.
const BABY_SPEED: &str = "minecraft:baby";
/// `REINFORCEMENT_CALLER_CHARGE_ID`.
const CALLER_CHARGE: &str = "minecraft:reinforcement_caller_charge";
/// `ZOMBIE_REINFORCEMENT_CALLEE_CHARGE`'s id.
const CALLEE_CHARGE: &str = "minecraft:reinforcement_callee_charge";
/// Paper's `door-breaking-difficulty` for zombies (hard), as a difficulty bit set.
const DOOR_DIFFICULTIES: u8 = 1 << 3;

/// The zombie's drowning tracker: 600 ticks with the eyes in water, then 300, into a drowned.
pub const DROWNING: TrackerSpec = TrackerSpec {
    data_slot: "DATA_DROWNED_CONVERSION_ID",
    total_affliction: 600,
    total_conversion: 300,
    to_type: "minecraft:drowned",
    reason: TransformReason::Drowned,
    sound: None,
};

/// The zombie's freezing tracker: 140 ticks in powder snow, then 300, into a frostbite.
pub const FREEZING_TO_FROSTBITE: TrackerSpec = TrackerSpec {
    data_slot: "DATA_FROSTBITE_CONVERSION_ID",
    total_affliction: 140,
    total_conversion: 300,
    to_type: "minecraft:frostbite",
    reason: TransformReason::Frozen,
    sound: Some(1056),
};

/// The husk's freezing tracker: into a zombie (sound 1041).
pub const HUSK_FREEZING: TrackerSpec = TrackerSpec {
    data_slot: "DATA_FROSTBITE_CONVERSION_ID",
    total_affliction: 140,
    total_conversion: 300,
    to_type: "minecraft:zombie",
    reason: TransformReason::Frozen,
    sound: Some(1041),
};

/// The drowned's freezing tracker: into a zombie (sound 1058).
pub const DROWNED_FREEZING: TrackerSpec = TrackerSpec {
    data_slot: "DATA_FROSTBITE_CONVERSION_ID",
    total_affliction: 140,
    total_conversion: 300,
    to_type: "minecraft:zombie",
    reason: TransformReason::Frozen,
    sound: Some(1058),
};

/// `registerGoals` of a zombie (also the husk's and the zombie villager's): see the module
/// documentation.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    register_base_goals(ai);
    let goals = &mut ai.goals;
    goals.add(
        2,
        GoalKind::SpearUse(SpearUseGoal::new(1.0, 1.0, 10.0, 2.0)),
    );
    goals.add(
        3,
        GoalKind::MeleeAttack(MeleeAttackGoal::new(MeleeKind::Zombie, 1.0, false)),
    );
    goals.add(
        6,
        GoalKind::MoveThroughVillage(MoveThroughVillageGoal::new(1.0, true, 4)),
    );
    goals.add(
        7,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(1.0)),
    );
    let targets = &mut ai.targets;
    let zombified_piglin = crate::entity::types::type_id("minecraft:zombified_piglin");
    targets.add(
        1,
        GoalKind::HurtByTarget(
            HurtByTargetGoal::new(Vec::new()).alert_others(zombified_piglin.into_iter().collect()),
        ),
    );
    targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Player,
            true,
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

/// `Zombie.registerGoals` before `addBehaviourGoals` (every zombie kind's): the turtle egg
/// attack 4, look at player 8, random look 8.
pub fn register_base_goals(ai: &mut MobAi) {
    let goals = &mut ai.goals;
    goals.add(
        4,
        GoalKind::RemoveBlock(RemoveBlockGoal::zombie_turtle_egg(1.0, 3)),
    );
    goals.add(
        8,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(
        8,
        GoalKind::RandomLookAround(RandomLookAroundGoal::default()),
    );
}

/// `Zombie.readAdditionalSaveData` (Paper's `Paper.ShouldBurnInDay` included) into `data`.
pub fn load_data(data: &mut ZombieData, nbt: &plank_nbt::Compound) {
    load_data_with(data, nbt, true, true);
}

/// `Zombie.readAdditionalSaveData` with the trackers a species has: `drowning` when it
/// `convertsInWater`, `freezing` when it `convertsWhenFreezing` (26.4 saves each only then;
/// 26.3 always saved the drowning tracker).
pub fn load_data_with(
    data: &mut ZombieData,
    nbt: &plank_nbt::Compound,
    drowning: bool,
    freezing: bool,
) {
    data.baby = nbt.boolean("IsBaby").unwrap_or(false);
    data.can_break_doors = nbt.boolean("CanBreakDoors").unwrap_or(false);
    if drowning || plank_data::game_data::current() == plank_data::GameVersion::V26_3 {
        data.drowning
            .load(nbt, "InWaterTime", "DrownedConversionTime");
    }
    if freezing && plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        data.freezing
            .load(nbt, "FreezingTime", "FrostbiteConversionTime");
    }
    data.should_burn_in_day = nbt.boolean("Paper.ShouldBurnInDay").unwrap_or(true);
}

/// `Zombie.addAdditionalSaveData` (Paper's `Paper.ShouldBurnInDay` included) of `data`.
pub fn save_data(data: &ZombieData, out: &mut plank_nbt::Compound) {
    save_data_with(data, out, true, true);
}

/// `Zombie.addAdditionalSaveData` with the trackers a species has; see [`load_data_with`].
pub fn save_data_with(
    data: &ZombieData,
    out: &mut plank_nbt::Compound,
    drowning: bool,
    freezing: bool,
) {
    out.insert("IsBaby", data.baby);
    out.insert("CanBreakDoors", data.can_break_doors);
    if drowning || plank_data::game_data::current() == plank_data::GameVersion::V26_3 {
        data.drowning
            .save(out, "InWaterTime", "DrownedConversionTime");
    }
    if freezing && plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        data.freezing
            .save(out, "FreezingTime", "FrostbiteConversionTime");
    }
    out.insert("Paper.ShouldBurnInDay", data.should_burn_in_day);
}

/// Removes the goals matching `pred` from a selector none of whose goals runs (a mob being
/// added), keeping the locks on the goals that stay.
fn remove_idle(selector: &mut GoalSelector, pred: impl Fn(&GoalKind) -> bool) {
    let mut new_index = Vec::with_capacity(selector.goals.len());
    let mut next = 0;
    for wrapped in &selector.goals {
        if pred(&wrapped.goal) {
            new_index.push(None);
        } else {
            new_index.push(Some(next));
            next += 1;
        }
    }
    selector.goals.retain(|wrapped| !pred(&wrapped.goal));
    for lock in &mut selector.locks {
        *lock = lock.and_then(|i| new_index.get(i).copied().flatten());
    }
}

/// `setCanBreakDoors(canBreakDoors)`'s goal and navigation part for the flag `species`
/// holds (see the module documentation).
pub fn sync_door_goal(ai: &mut MobAi, species: &mut Species) {
    let Some(data) = species.zombie_mut() else {
        return;
    };
    let is_door = |goal: &GoalKind| matches!(goal, GoalKind::BreakDoor(_));
    let has = ai.goals.goals.iter().any(|w| is_door(&w.goal));
    if !ai.navigation.kind.can_navigate_ground() {
        if has {
            remove_idle(&mut ai.goals, is_door);
        }
        data.can_break_doors = false;
        return;
    }
    match (data.can_break_doors, has) {
        (true, false) => {
            ai.navigation.set_can_open_doors(true);
            ai.goals.add(
                1,
                GoalKind::BreakDoor(BreakDoorGoal::new(DOOR_DIFFICULTIES)),
            );
        }
        (false, true) => {
            ai.navigation.set_can_open_doors(false);
            remove_idle(&mut ai.goals, is_door);
        }
        _ => {}
    }
}

/// `setBaby(baby)` of the zombie or husk `entity`: the flag and its synched value, the
/// transient `baby` speed bonus (+50%, Paper's `baby-zombie-movement-modifier`), and the
/// baby dimensions.
pub fn set_baby(entity: &mut Entity, baby: bool) {
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Some(zombie) = mob.species.zombie_mut() else {
        return;
    };
    zombie.baby = baby;
    let attributes = &mut mob.living.attributes;
    attributes.remove_modifier(MOVEMENT_SPEED, BABY_SPEED);
    if baby {
        attributes.add_modifier(
            MOVEMENT_SPEED,
            AttributeModifier::new(BABY_SPEED, 0.5, Operation::AddMultipliedBase),
            false,
        );
    }
    let (width, height, _) = scaled_dimensions(type_id, &mob.species, baby, scale_of(mob));
    entity.base.width = width;
    entity.base.height = height;
    if let Some(slot) = index(type_id, "DATA_BABY_ID") {
        entity.base.data.set(slot, DataValue::Boolean(baby));
    }
}

/// The species part of `aiStep` (`Zombie.tick`'s tail): the drowning tracker, then the
/// living flags' synched value (a spear in use).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    tick_drowning(cx, &DROWNING);
    if cx.entity().is_some() {
        tick_freezing(cx);
    }
}

/// The freezing tracker of the species (zombie to frostbite, frostbite/husk/drowned to
/// zombie): 140 ticks in powder snow without freeze-immune wearables, then the conversion.
pub fn tick_freezing(cx: &mut MobCtx<'_>) {
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        return;
    }
    let spec = match &cx.mob().species {
        Species::Zombie(_) => FREEZING_TO_FROSTBITE,
        Species::Husk(_) => HUSK_FREEZING,
        Species::Drowned(_) => DROWNED_FREEZING,
        _ => return,
    };
    let in_powder_snow = cx.base().in_powder_snow;
    let immune = crate::entity::mob::tick::freeze_immune_wearer(cx.mob());
    convert::tick_tracker(cx, &spec, in_powder_snow && !immune);
    if cx.entity().is_some() {
        super::skeleton::sync_living_flags(cx);
    }
}

/// The drowning tracker with `spec` (the eyes in water), then the living flags.
pub(super) fn tick_drowning(cx: &mut MobCtx<'_>, spec: &TrackerSpec) {
    let in_water =
        crate::entity::physics::fluid::eyes_in_water(cx.world.as_dyn(), EntityRef::Stored(cx.id));
    convert::tick_tracker(cx, spec, in_water);
    if cx.entity().is_some() {
        super::skeleton::sync_living_flags(cx);
    }
}

/// The species part of `actuallyHurt` after a hurt: the reinforcements.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    if outcome.hurt {
        reinforcements(cx, source);
    }
}

/// Whether `entity` is a living entity of the level (a player or a mob).
fn is_living(cx: &MobCtx<'_>, entity: EntityRef) -> bool {
    match entity {
        EntityRef::Player(id) => cx.world.players().iter().any(|p| p.entity_id == id),
        EntityRef::Stored(id) => matches!(
            cx.world.context_ref().entities.get(id).map(|e| &e.kind),
            Some(EntityKind::Mob(_))
        ),
    }
}

/// `Mth.nextInt(random, min, max)`.
fn next_between(cx: &mut MobCtx<'_>, min: i32, max: i32) -> i32 {
    if min >= max {
        min
    } else {
        cx.e().next_int(max - min + 1) + min
    }
}

/// `Zombie.hurtServer`'s reinforcement part (see the module documentation).
#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor of the mob's position"
)]
fn reinforcements(cx: &mut MobCtx<'_>, source: &DamageSource) {
    if !cx.world.context_ref().rules.spawn_mobs || !cx.world.context_ref().rules.spawn_monsters {
        return;
    }
    let target = cx
        .target()
        .or_else(|| source.causing.filter(|entity| is_living(cx, *entity)));
    let Some(target) = target else {
        return;
    };
    if cx.environment().difficulty != 3 {
        return;
    }
    let chance = cx.attribute(SPAWN_REINFORCEMENTS);
    if f64::from(cx.e().next_float()) >= chance {
        return;
    }
    let pos = cx.base().pos;
    let (x, y, z) = (
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    let type_id = cx.type_id();
    let mut reinforcement = spawn::create(cx.world, type_id, pos);
    for _ in 0..50 {
        let (xt, yt, zt) = {
            let mut offset = || {
                let distance = next_between(cx, 7, 40);
                distance * next_between(cx, -1, 1)
            };
            (x + offset(), y + offset(), z + offset())
        };
        let spot = BlockPos::new(xt, yt, zt);
        if !reinforcement_spot_ok(cx.world, type_id, spot) {
            continue;
        }
        let at = Vec3::new(f64::from(xt), f64::from(yt), f64::from(zt));
        reinforcement.base.pos = at;
        reinforcement.base.old_pos = at;
        let aabb = reinforcement.base.bounding_box();
        // ZF: the drowned `canSpawnInLiquids`.
        let liquids_ok = matches!(reinforcement.kind, EntityKind::Mob(ref mob) if matches!(mob.species, Species::Drowned(_)));
        if near_live_player(cx.world.as_dyn(), at, 7.0)
            || obstructed(cx.world.as_dyn(), &aabb)
            || !no_collision(cx.world.as_dyn(), &aabb, &CollisionContext::empty())
            || (!liquids_ok && contains_any_liquid(cx.world.as_dyn(), &aabb))
        {
            continue;
        }
        set_reinforcement_target(cx, &mut reinforcement, target);
        spawn::finalize_spawn(
            cx.world,
            &mut reinforcement,
            SpawnReason::Reinforcements,
            &mut spawn::SpawnGroupData::default(),
        );
        let added = spawn::add_mob(cx.world, reinforcement, SpawnReason::Reinforcements);
        let attributes = &mut cx.mob_mut().living.attributes;
        let existing = attributes
            .modifier(SPAWN_REINFORCEMENTS, CALLER_CHARGE)
            .map_or(0.0, |m| m.amount);
        attributes.remove_modifier(SPAWN_REINFORCEMENTS, CALLER_CHARGE);
        attributes.add_modifier(
            SPAWN_REINFORCEMENTS,
            AttributeModifier::new(CALLER_CHARGE, existing - 0.05, Operation::AddValue),
            true,
        );
        if let Some(id) = added
            && let Some(EntityKind::Mob(mob)) =
                cx.world.context().entities.get_mut(id).map(|e| &mut e.kind)
        {
            mob.living.attributes.add_modifier(
                SPAWN_REINFORCEMENTS,
                AttributeModifier::new(CALLEE_CHARGE, f64::from(-0.05_f32), Operation::AddValue),
                true,
            );
        }
        return;
    }
}

/// `SpawnPlacements.isSpawnPositionOk` and `checkSpawnRules(REINFORCEMENT)` of a reinforcement
/// of type `type_id` at `spot`: the zombie's and husk's ground rule, the drowned's water
/// placement and rule (ZF), the monster rule of the other zombie kinds; `L` draws.
fn reinforcement_spot_ok(world: &mut dyn BlockWorld, type_id: i32, spot: BlockPos) -> bool {
    use super::super::placement;
    if let Some("minecraft:zombie" | "minecraft:husk") = crate::entity::types::type_name(type_id) {
        spawn_position_ok(world.as_dyn(), type_id, spot)
            && check_monster_spawn_rules(world, type_id, spot)
    } else {
        {
            let place = placement::placement_for(type_id);
            if !placement::check_position(world.as_dyn(), type_id, place, spot) {
                return false;
            }
            let mut l = std::mem::replace(
                &mut world.context().random,
                crate::loot::random::LegacyRandom::new(0),
            );
            let ok = placement::check_type_rule(
                world.as_dyn(),
                type_id,
                SpawnReason::Reinforcements,
                spot,
                &mut l,
            );
            world.context().random = l;
            ok
        }
    }
}

/// `reinforcement.setTarget(target, REINFORCEMENT_TARGET)` before it is added: the target as
/// the caller sees it, through the `entity.target` hook (a cancel leaves it without one).
fn set_reinforcement_target(cx: &mut MobCtx<'_>, reinforcement: &mut Entity, target: EntityRef) {
    let target = cx.valid_target(target).then_some(target);
    let entity = reinforcement.base.id;
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let reason = TargetReason::ReinforcementTarget;
    let decision = hooks.ask(|hooks| {
        hooks.entity_target(
            scope,
            &EntityTarget {
                entity,
                target,
                reason,
            },
        )
    });
    let target = match decision {
        Decision::Allow => target,
        Decision::Cancel => return,
        Decision::Modify(other) => other.filter(|other| cx.valid_target(*other)),
    };
    if let EntityKind::Mob(mob) = &mut reinforcement.kind {
        mob.mob.target = target;
    }
    cx.world.context().observe(|| Observed::TargetChanged {
        entity,
        target,
        reason,
    });
}

/// `hasNearbyAlivePlayerThatAffectsSpawning(x, y, z, range)`.
fn near_live_player(world: &dyn BlockWorld, at: Vec3, range: f64) -> bool {
    world.players().iter().any(|player| {
        let (dx, dy, dz) = (
            player.feet.x - at.x,
            player.feet.y - at.y,
            player.feet.z - at.z,
        );
        player.alive && !player.spectator && dx * dx + dy * dy + dz * dz < range * range
    })
}

/// `isUnobstructed(entity)`: no live entity that blocks building (mobs, players, falling
/// blocks, primed TNT) overlaps `aabb`.
fn obstructed(world: &dyn BlockWorld, aabb: &plank_data::shapes::Aabb) -> bool {
    let entities = &world.context_ref().entities;
    entities
        .query(aabb, |_| true)
        .into_iter()
        .any(|entry| match entry {
            IndexEntry::Player(_) => true,
            IndexEntry::Entity(id) => entities.get(id).is_some_and(|e| {
                e.base.is_alive()
                    && matches!(
                        e.kind,
                        EntityKind::Mob(_) | EntityKind::FallingBlock(_) | EntityKind::PrimedTnt(_)
                    )
            }),
        })
}

/// `Level.containsAnyLiquid(box)`.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor and Mth.ceil")]
fn contains_any_liquid(world: &dyn BlockWorld, aabb: &plank_data::shapes::Aabb) -> bool {
    for x in aabb[0].floor() as i32..aabb[3].ceil() as i32 {
        for y in aabb[1].floor() as i32..aabb[4].ceil() as i32 {
            for z in aabb[2].floor() as i32..aabb[5].ceil() as i32 {
                let state = world.state(BlockPos::new(x, y, z));
                if !crate::fluids::state::fluid_state(state).is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

// =============================================================================================
// The monster placement rule (shared later with natural spawning)
// =============================================================================================

/// The registry name of a block state's block.
fn block_name(state: u16) -> &'static str {
    plank_data::blocks::block_of_state(state).map_or("", |b| b.name)
}

/// `BlockState.isValidSpawn(level, pos, type)` for a monster that is not fire immune: see
/// [`valid_spawn_floor_for`].
pub fn valid_spawn_floor(state: u16) -> bool {
    valid_spawn_floor_for(state, false)
}

/// `BlockState.isValidSpawn(level, pos, type)` with the type's fire immunity: the blocks
/// that refuse (bedrock, barrier, glass, ice, leaves, trapdoors, ...) or always accept
/// (soul sand, pumpkins, redstone lamp, mud) by name, else a sturdy top face and a light
/// emission below 14. Magma refuses only non-fire-immune types (official 26.3 and 26.4
/// `Blocks.MAGMA_BLOCK`: its spawn predicate is `entityType.fireImmune()`).
pub fn valid_spawn_floor_for(state: u16, fire_immune: bool) -> bool {
    let name = block_name(state);
    // Any `IceBlock` (ice, frosted ice, brittle ice, ...) refuses every monster but the polar
    // bear, which has its own spawn rule.
    let ice = plank_data::physics::block_of_state(state)
        .is_some_and(|b| crate::blocks::classes::is_ice_block(b.class));
    let never =
        ice || matches!(
            name,
            "minecraft:bedrock"
                | "minecraft:barrier"
                | "minecraft:moving_piston"
                | "minecraft:repeater"
                | "minecraft:chorus_flower"
                | "minecraft:scaffolding"
                | "minecraft:firefly_bush"
        ) || (name == "minecraft:magma_block" && !fire_immune)
            || name.ends_with("_trapdoor")
            || name.ends_with("_leaves")
            || name == "minecraft:glass"
            || name.ends_with("stained_glass")
            || name == "minecraft:tinted_glass";
    if never {
        return false;
    }
    let always = matches!(
        name,
        "minecraft:soul_sand"
            | "minecraft:carved_pumpkin"
            | "minecraft:jack_o_lantern"
            | "minecraft:redstone_lamp"
            | "minecraft:mud"
    );
    always
        || (crate::blocks::support::is_face_sturdy(state, Face::Up, SupportType::Full)
            && plank_data::light::emission(state) < 14)
}

/// `EntityType.isBlockDangerous` for a monster without immunities: burning blocks (fire,
/// lava, magma, a lit campfire, a lava cauldron), wither roses, sweet berry bushes, cacti and
/// powder snow.
fn dangerous(state: u16) -> bool {
    let name = block_name(state);
    let lit = plank_data::blocks::property_of(state, "lit") == Some("true");
    matches!(
        name,
        "minecraft:fire"
            | "minecraft:soul_fire"
            | "minecraft:lava"
            | "minecraft:magma_block"
            | "minecraft:lava_cauldron"
            | "minecraft:wither_rose"
            | "minecraft:sweet_berry_bush"
            | "minecraft:cactus"
            | "minecraft:powder_snow"
    ) || (lit && name.ends_with("campfire"))
}

/// `NaturalSpawner.isValidEmptySpawnBlock` at `pos`.
pub fn valid_empty(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let state = world.state(pos);
    let prevents =
        crate::blocks::families::state::in_tag(state, "minecraft:prevent_mob_spawning_inside");
    !crate::blocks::support::is_collision_shape_full_block(state)
        && !world.behaviour().is_signal_source(state)
        && crate::fluids::state::fluid_state(state).is_empty()
        && !prevents
        && !dangerous(state)
}

/// `SpawnPlacementTypes.ON_GROUND.isSpawnPositionOk(level, pos, type)` for the type
/// `type_id`: a valid floor below (the ice blocks allow only the polar bear) and two empty
/// blocks.
pub fn spawn_position_ok(world: &dyn BlockWorld, type_id: i32, pos: BlockPos) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    let floor = world.state(below);
    let ice = plank_data::physics::block_of_state(floor)
        .is_some_and(|b| crate::blocks::classes::is_ice_block(b.class));
    let polar_bear = crate::entity::types::type_name(type_id) == Some("minecraft:polar_bear");
    (if ice {
        polar_bear
    } else {
        valid_spawn_floor(floor)
    }) && valid_empty(world, pos)
        && valid_empty(world, above)
}

/// `Monster.isDarkEnoughToSpawn(level, pos, L)`: the sky light at most `L.nextInt(32)`, the
/// block light within the dimension's limit, then the local brightness (darkened by 10 in a
/// thunderstorm) at most the dimension's light test (the overworld draws `L.nextInt(8)`).
pub fn dark_enough(world: &mut dyn BlockWorld, pos: BlockPos) -> bool {
    use crate::world::light;
    let sky = light::sky_light(world.as_dyn(), pos);
    if sky > world.context().random.next_int_bounded(32) {
        return false;
    }
    let environment = world.context_ref().environment;
    let (block_limit, fixed_level) = match environment.dimension {
        "minecraft:the_nether" => (15, Some(7)),
        "minecraft:the_end" => (0, Some(15)),
        _ => (0, None),
    };
    if block_limit < 15 && light::block_light(world.as_dyn(), pos) > block_limit {
        return false;
    }
    let brightness = if environment.thundering {
        light::raw_brightness(world.as_dyn(), pos, 10)
    } else {
        light::max_local_raw_brightness(world.as_dyn(), pos)
    };
    let test = match fixed_level {
        Some(level) => level,
        None => world.context().random.next_int_bounded(8),
    };
    brightness <= test
}

/// `SpawnPlacements.checkSpawnRules` of a zombie or husk at `pos` for a reinforcement: not in
/// peaceful, `checkMonsterSpawnRules` (dark enough, a valid floor), and for the husk
/// (`checkSurfaceMonstersSpawnRules`) the sky in sight.
pub fn check_monster_spawn_rules(world: &mut dyn BlockWorld, type_id: i32, pos: BlockPos) -> bool {
    if world.context_ref().environment.difficulty == 0 {
        return false;
    }
    if !dark_enough(world, pos) {
        return false;
    }
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    if !valid_spawn_floor(world.state(below)) {
        return false;
    }
    crate::entity::types::type_name(type_id) != Some("minecraft:husk")
        || crate::world::light::sky_light(world.as_dyn(), pos) >= 15
}

// =============================================================================================
// Sounds and experience
// =============================================================================================

/// The sound event id of `name`.
pub(super) fn sound(name: &str) -> Option<u32> {
    super::super::sounds::sound_id(name)
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet {
        ambient: sound("minecraft:entity.zombie.ambient"),
        hurt: sound("minecraft:entity.zombie.hurt"),
        death: sound("minecraft:entity.zombie.death"),
        step: sound("minecraft:entity.zombie.step"),
    }
}

/// `getBaseExperienceReward`: a monster's 5 plus the worn items, a baby's 12 (DR's
/// [`super::super::drops::base_experience_reward`]).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

#[cfg(test)]
#[path = "zombie_tests.rs"]
mod tests;
