//! `SkeletonTrapGoal` (M11d HC): the skeleton horse ambush.
//!
//! While a skeleton horse is trapped, a non-spectator player within ten blocks triggers it:
//! the trap is disarmed, the horse is tamed and aged to adult, a visual-only lightning bolt
//! strikes at it, and a skeleton with a bow (and an iron helmet when its head is empty)
//! mounts it. Three more skeleton horses are created at the same spot, each with a skeleton
//! rider, and pushed apart by `triangle(0, 1.1485)` from the horse's entity random.
//!
//! Plank has no `SkeletonTrapGoal` in the goal selector: [`tick`] runs from the skeleton
//! horse's post-tick and checks the same condition every tick. Paper's
//! `SkeletonHorseTrapEvent` is not in the hook surface yet (the enchantment draws of the
//! riders are the same known difference as the other spawn equipment).

use plank_types::Vec3;

use crate::entity::EntityKind;
use crate::entity::mob::kinds::skeleton_horse::SkeletonHorseData;
use crate::entity::mob::species::Species;
use crate::entity::mob::{Mob, MobCtx, spawn};
use crate::hooks::{Decision, LightningCause, PlayerRef, SkeletonHorseTrap, SpawnReason};
use crate::world::BlockWorld;
use crate::world::difficulty::DifficultyInstance;

/// `SkeletonHorse.TRAP_MAX_LIFE`: the trapped horse gives up after this many ticks.
pub const TRAP_MAX_LIFE: i32 = 18000;
/// `hasNearbyAlivePlayer(..., 10.0)`: the trigger distance.
pub const TRIGGER_DISTANCE: f64 = 10.0;
/// `LIGHTNING_INVULNERABLE_TICKS`: the invulnerability of the freshly spawned riders.
pub const LIGHTNING_INVULNERABLE_TICKS: i32 = 60;
/// The extra skeleton horses of the ambush (`for (int i = 0; i < 3; i++)`).
pub const EXTRA_HORSES: i32 = 3;

/// The trap data of `mob`, if it is a skeleton horse.
fn data(mob: &Mob) -> Option<&SkeletonHorseData> {
    match &mob.species {
        Species::SkeletonHorse(data) => Some(data),
        _ => None,
    }
}

/// Whether the skeleton horse `mob` is trapped.
pub fn is_trap(mob: &Mob) -> bool {
    data(mob).is_some_and(|data| data.is_trap)
}

/// `canUse`: the alive players (not spectators) within ten blocks, the event's eligible
/// humans (`PLAYER_AFFECTS_SPAWNING`).
fn eligible_players(cx: &MobCtx<'_>, pos: Vec3) -> Vec<PlayerRef> {
    let distance = TRIGGER_DISTANCE * TRIGGER_DISTANCE;
    cx.world
        .players()
        .iter()
        .filter(|player| {
            player.alive && !player.spectator && player.feet.distance_squared(pos) <= distance
        })
        .map(|player| PlayerRef {
            entity_id: player.entity_id,
            uuid: player.uuid,
        })
        .collect()
}

/// `ServerLevel.tickThunder`'s trap horse: a skeleton horse with the trap armed and the age
/// 0 at `pos` (no `finalizeSpawn`: only its constructor draws), added to the level.
pub fn spawn_trap_horse(world: &mut dyn BlockWorld, pos: Vec3) {
    let Some(type_id) = crate::entity::types::type_id("minecraft:skeleton_horse") else {
        return;
    };
    let mut entity = spawn::create(world, type_id, pos);
    entity.base.pos = pos;
    entity.base.old_pos = pos;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        if let Species::SkeletonHorse(data) = &mut mob.species {
            data.is_trap = true;
        }
        if let Some(ageable) = mob.mob.ageable.as_mut() {
            ageable.age = 0;
        }
    }
    spawn::add_mob(world, entity, SpawnReason::Lightning);
}

/// The post-tick of the skeleton horse: trigger the trap when it is armed and a player is
/// near, after Paper's `SkeletonHorseTrapEvent` (a cancel leaves it trapped).
pub fn tick(cx: &mut MobCtx<'_>) {
    if !is_trap(cx.mob()) {
        return;
    }
    let pos = cx.base().pos;
    let eligible = eligible_players(cx, pos);
    if eligible.is_empty() {
        return;
    }
    let event = SkeletonHorseTrap {
        horse: cx.id,
        eligible_players: eligible,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.skeleton_horse_trap(scope, &event)),
        Decision::Cancel
    ) {
        return;
    }
    trigger(cx);
}

/// `setTrap(flag)` of the skeleton horse in `cx`.
pub fn set_trap(cx: &mut MobCtx<'_>, trapped: bool) {
    if let Species::SkeletonHorse(data) = &mut cx.mob_mut().species {
        data.is_trap = trapped;
    }
}

/// The trap firing: disarm and tame the horse, strike the visual bolt, mount a skeleton and
/// spawn three more skeleton horses with their riders.
fn trigger(cx: &mut MobCtx<'_>) {
    let id = cx.id;
    let pos = cx.base().pos;
    let difficulty = DifficultyInstance::at(cx.world.as_dyn(), cx.base().block_pos());
    {
        let Some(data) = (match &mut cx.mob_mut().species {
            Species::SkeletonHorse(data) => Some(data),
            _ => None,
        }) else {
            return;
        };
        data.is_trap = false;
        data.horse.tame.tame = true;
    }
    if let Some(ageable) = cx.mob_mut().mob.ageable.as_mut() {
        ageable.age = 0;
    }
    super::sync_horse(cx);
    // The bolt is added visual only (`setVisualOnly(true)`), through Paper's strike hook.
    let _ = crate::entity::lightning::strike(cx.world, pos, true, None, LightningCause::Trap);
    // The rider of the trap horse itself.
    if let Some(mut skeleton) = create_skeleton(cx.world, difficulty, pos) {
        skeleton.base.vehicle = Some(id);
        if let Some(horse) = cx.world.context().entities.get_mut(id) {
            horse.base.passenger_ids.push(skeleton.base.id);
        }
        spawn::add_mob(cx.world, skeleton, SpawnReason::Lightning);
    }
    // The three extra horses, each with its rider, pushed apart by the horse's random.
    for _ in 0..EXTRA_HORSES {
        let Some(mut horse) = create_horse(cx.world, difficulty, pos) else {
            continue;
        };
        let horse_id = horse.base.id;
        let Some(mut skeleton) = create_skeleton(cx.world, difficulty, pos) else {
            continue;
        };
        skeleton.base.vehicle = Some(horse_id);
        horse.base.passenger_ids.push(skeleton.base.id);
        let x = cx.e().triangle(0.0, 1.1485);
        let z = cx.e().triangle(0.0, 1.1485);
        horse.base.motion = Vec3::new(
            horse.base.motion.x + x,
            horse.base.motion.y,
            horse.base.motion.z + z,
        );
        cx.world.context().mob_tick.jockey_riders.push(skeleton);
        spawn::add_mob(cx.world, horse, SpawnReason::Lightning);
    }
}

/// `createHorse`: a skeleton horse at `pos`, finalized for the trigger, invulnerable for a
/// moment, persistent, tamed and adult.
fn create_horse(
    world: &mut dyn BlockWorld,
    difficulty: DifficultyInstance,
    pos: Vec3,
) -> Option<crate::entity::Entity> {
    let type_id = crate::entity::types::type_id("minecraft:skeleton_horse")?;
    let mut horse = spawn::create(world, type_id, pos);
    spawn::finalize_with(
        world,
        &mut horse,
        SpawnReason::Lightning,
        &mut spawn::SpawnGroupData::default(),
        difficulty,
    );
    horse.base.invulnerable_time = LIGHTNING_INVULNERABLE_TICKS;
    if let EntityKind::Mob(mob) = &mut horse.kind {
        mob.mob.persistence_required = true;
        if let Species::SkeletonHorse(data) = &mut mob.species {
            data.horse.tame.tame = true;
        }
        if let Some(ageable) = mob.mob.ageable.as_mut() {
            ageable.age = 0;
        }
    }
    Some(horse)
}

/// `createSkeleton`: a skeleton at `pos`, finalized for the trigger, invulnerable for a
/// moment, persistent, with an iron helmet when its head is empty and a bow in its main hand.
fn create_skeleton(
    world: &mut dyn BlockWorld,
    difficulty: DifficultyInstance,
    pos: Vec3,
) -> Option<crate::entity::Entity> {
    use plank_items::components::equippable::EquipmentSlot;
    let type_id = crate::entity::types::type_id("minecraft:skeleton")?;
    let mut skeleton = spawn::create(world, type_id, pos);
    spawn::finalize_with(
        world,
        &mut skeleton,
        SpawnReason::Lightning,
        &mut spawn::SpawnGroupData::default(),
        difficulty,
    );
    skeleton.base.invulnerable_time = LIGHTNING_INVULNERABLE_TICKS;
    if let EntityKind::Mob(mob) = &mut skeleton.kind {
        mob.mob.persistence_required = true;
        if mob.mob.equipment.get(EquipmentSlot::Head).is_empty()
            && let Some(helmet) = plank_items::ItemId::from_name("minecraft:iron_helmet")
        {
            mob.mob
                .equipment
                .set(EquipmentSlot::Head, plank_items::ItemStack::of(helmet, 1));
        }
        // The bow of the finalized skeleton stays (the enchantment draws are not modelled).
    }
    Some(skeleton)
}
