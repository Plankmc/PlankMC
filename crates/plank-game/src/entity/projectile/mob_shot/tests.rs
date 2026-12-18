//! ZS's mob shot suite (M3.3): the arrow's draws, damage, aim and spread, the hooks.

use std::sync::Arc;

use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::*;
use crate::entity::events::EntityEvent;
use crate::entity::players::NoPlayers;
use crate::entity::projectile::shoot::movement_to_shoot;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const SKELETON_AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);
const TARGET_AT: Vec3 = Vec3::new(10.5, 64.0, 3.5);

fn arena(difficulty: i32) -> (MemoryWorld, i32, i32) {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = difficulty;
    let skeleton = world.add_mob("minecraft:skeleton", SKELETON_AT);
    let target = world.add_mob("minecraft:cow", TARGET_AT);
    if let Some(EntityKind::Mob(mob)) = world
        .context()
        .entities
        .get_mut(skeleton)
        .map(|e| &mut e.kind)
    {
        mob.mob.equipment.set(
            EquipmentSlot::Mainhand,
            ItemStack::of(ItemId::from_name("minecraft:bow").unwrap(), 1),
        );
    }
    (world, skeleton, target)
}

fn shoot_at(world: &mut MemoryWorld, skeleton: i32, target: i32, power: f32) -> Option<i32> {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id: skeleton,
    };
    shoot_arrow(&mut cx, EntityRef::Stored(target), power)
}

/// `rangedAttackUncertainty`: 14, 10, 6, 2 from peaceful to hard.
#[test]
fn inaccuracy_by_difficulty() {
    assert_eq!([0, 1, 2, 3].map(uncertainty), [14.0, 10.0, 6.0, 2.0]);
}

/// The draws in order (UUID, the damage triangle, the three spread triangles, the sound
/// pitch), the damage `power × 2 + triangle(id × 0.11, 0.57425)`, the motion aimed at a third
/// of the target's height, and a pickup the player cannot take.
#[test]
fn arrow_draws_damage_and_aim() {
    for difficulty in [1, 3] {
        let (mut world, skeleton, target) = arena(difficulty);
        world.seed_randoms(42, 43, 44);
        let arrow = shoot_at(&mut world, skeleton, target, 1.0).expect("an arrow");
        let mut expected = JavaRandom::new(42).with_float_double();
        let uuid = insecure_uuid(&mut expected);
        let damage = 2.0 + expected.triangle(f64::from(difficulty) * 0.11, 0.57425);
        let eye = SKELETON_AT.y
            + crate::entity::mob::eye_offset(
                crate::entity::types::info(
                    crate::entity::types::type_id("minecraft:skeleton").unwrap(),
                )
                .unwrap()
                .eye_height,
            );
        let start_y = eye - f64::from(0.1_f32);
        let cow_height = f64::from(
            crate::entity::types::info(crate::entity::types::type_id("minecraft:cow").unwrap())
                .unwrap()
                .height,
        );
        let (dx, dz) = (TARGET_AT.x - SKELETON_AT.x, TARGET_AT.z - SKELETON_AT.z);
        let dy = TARGET_AT.y + cow_height * 0.333_333_333_333_333_3 - start_y;
        let distance = (dx * dx + dz * dz).sqrt();
        let motion = movement_to_shoot(
            &mut expected,
            Vec3::new(dx, dy + distance * f64::from(0.2_f32), dz),
            1.6,
            uncertainty(difficulty),
        );
        let pitch = 1.0 / (expected.next_float() * 0.4 + 0.8);
        let entity = world.context_ref().entities.get(arrow).unwrap();
        assert_eq!(entity.base.uuid, uuid);
        assert_eq!(entity.base.motion, motion);
        assert!((entity.base.pos.y - start_y).abs() < 1e-12);
        let EntityKind::Projectile(projectile) = &entity.kind else {
            panic!("not a projectile")
        };
        let state = projectile.kind.arrow().unwrap();
        assert_eq!(state.base_damage, damage);
        assert_eq!(state.pickup, Pickup::Disallowed);
        assert_eq!(state.item.item().name(), "minecraft:arrow");
        assert!(state.weapon.is_some());
        let owner = world
            .context_ref()
            .entities
            .get(skeleton)
            .unwrap()
            .base
            .uuid;
        assert_eq!(projectile.common.owner, Some(owner));
        assert_eq!(
            world.context().entity_random.next_long(),
            expected.next_long()
        );
        let sound = crate::entity::mob::sounds::sound_id("minecraft:entity.skeleton.shoot");
        assert!(world.context().events.entities.take().iter().any(|e| matches!(
            e,
            EntityEvent::Sound { sound: s, pitch: p, .. } if Some(*s) == sound && p.to_bits() == pitch.to_bits()
        )));
    }
}

/// The aim's rise: 26.3 hardcodes `distance × 0.2F`; 26.4 uses the arrow's
/// `getTrajectoryCorrectionFactor` (`gravity × 4` = 0.05 × 4 in double), which differs
/// from the widened float in the last bits.
#[test]
fn arrow_aim_uses_the_trajectory_factor_in_26_4() {
    use plank_data::{GameVersion, game_data};

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let (mut world, skeleton, target) = arena(1);
            world.seed_randoms(42, 43, 44);
            let arrow = shoot_at(&mut world, skeleton, target, 1.0).expect("an arrow");
            let mut expected = JavaRandom::new(42).with_float_double();
            let _uuid = insecure_uuid(&mut expected);
            let _damage = 2.0 + expected.triangle(0.11, 0.57425);
            let eye = SKELETON_AT.y
                + crate::entity::mob::eye_offset(
                    crate::entity::types::info(
                        crate::entity::types::type_id("minecraft:skeleton").unwrap(),
                    )
                    .unwrap()
                    .eye_height,
                );
            let start_y = eye - f64::from(0.1_f32);
            let cow_height = f64::from(
                crate::entity::types::info(crate::entity::types::type_id("minecraft:cow").unwrap())
                    .unwrap()
                    .height,
            );
            let (dx, dz) = (TARGET_AT.x - SKELETON_AT.x, TARGET_AT.z - SKELETON_AT.z);
            let dy = TARGET_AT.y + cow_height * 0.333_333_333_333_333_3 - start_y;
            let distance = (dx * dx + dz * dz).sqrt();
            let factor = match version {
                GameVersion::V26_3 => f64::from(0.2_f32),
                GameVersion::V26_4 => 0.05 * 4.0,
            };
            let motion = movement_to_shoot(
                &mut expected,
                Vec3::new(dx, dy + distance * factor, dz),
                1.6,
                uncertainty(1),
            );
            let entity = world.context_ref().entities.get(arrow).unwrap();
            assert_eq!(entity.base.motion, motion, "{version:?}");
        });
    }
}

/// Spectral arrows in the off hand are shot as spectral arrows.
#[test]
fn held_spectral_arrows() {
    let (mut world, skeleton, target) = arena(2);
    if let Some(EntityKind::Mob(mob)) = world
        .context()
        .entities
        .get_mut(skeleton)
        .map(|e| &mut e.kind)
    {
        mob.mob.equipment.set(
            EquipmentSlot::Offhand,
            ItemStack::of(ItemId::from_name("minecraft:spectral_arrow").unwrap(), 4),
        );
    }
    let arrow = shoot_at(&mut world, skeleton, target, 1.0).unwrap();
    let entity = world.context_ref().entities.get(arrow).unwrap();
    assert_eq!(
        crate::entity::types::type_name(entity.base.type_id),
        Some("minecraft:spectral_arrow")
    );
}

/// Paper: a cancelled `entity.shoot_bow` adds no arrow and plays no sound; a cancelled
/// `projectile.launch` adds no arrow but the sound plays.
#[test]
fn shoot_hooks_cancel() {
    let (mut world, skeleton, target) = arena(2);
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    hooks.answer(HookId::EntityShootBow, Answer::Cancel);
    assert_eq!(shoot_at(&mut world, skeleton, target, 1.0), None);
    assert!(hooks.calls_of(HookId::ProjectileLaunch).is_empty());
    assert!(
        world
            .context()
            .events
            .entities
            .take()
            .iter()
            .all(|e| !matches!(e, EntityEvent::Sound { .. }))
    );
    hooks.allow(HookId::EntityShootBow);
    hooks.answer(HookId::ProjectileLaunch, Answer::Cancel);
    assert_eq!(shoot_at(&mut world, skeleton, target, 1.0), None);
    assert_eq!(hooks.calls_of(HookId::ProjectileLaunch).len(), 1);
    assert!(
        world
            .context()
            .events
            .entities
            .take()
            .iter()
            .any(|e| matches!(e, EntityEvent::Sound { .. }))
    );
    let arrows = world
        .context_ref()
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Projectile(_)))
        .count();
    assert_eq!(arrows, 0);
}
