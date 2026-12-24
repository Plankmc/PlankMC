//! The mace (M10b design B43, B44; X2 S11's numbers): S11's arena with the Attacker at
//! (0.5, y, 0.5) facing +x and the Victim at (2.5, y, 0.5).

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::combat::attack::{self, AttackerSnapshot, TargetSnapshot};
use crate::enchant::condition::EntityFacts;
use crate::enchant::effects::{PostAttackEffect, PostAttackTarget};
use crate::entity::events::EntityEvent;
use crate::living::damage::armor_fraction;
use crate::loot::tests::tool;
use crate::world::PlayerFacts;
use crate::world::explosion::{BlockInteraction, ExplosionVisuals};
use crate::world::memory::MemoryWorld;

const Y: f64 = 64.0;

/// S11's Attacker with a mace (attack damage 6) after falling `fall`, airborne, full
/// strength.
fn smasher(weapon: ItemStack, fall: f64) -> AttackerSnapshot {
    AttackerSnapshot {
        id: 1,
        pos: Vec3::new(0.5, Y, 0.5),
        yaw: -90.0,
        weapon,
        attack_damage: 6.0,
        attack_knockback: 0.0,
        strength: 1.0,
        fall_distance: fall,
        on_ground: false,
        on_climbable: false,
        in_water: false,
        blind: false,
        passenger: false,
        sprinting: false,
        known_lateral_speed_sqr: 0.0,
        movement_speed: 0.1,
        fall_flying: false,
        main_hand: None,
    }
}

fn victim() -> TargetSnapshot {
    TargetSnapshot {
        target: EntityRef::Player(2),
        bounding_box: PlayerFacts::standing(2, Vec3::new(2.5, Y, 0.5)).bounding_box,
        living: true,
        attackable: true,
        facts: None,
    }
}

fn mace() -> ItemStack {
    tool("minecraft:mace", &[])
}

/// The resolver's hurt: (source type, amount).
fn hurt(attacker: &AttackerSnapshot) -> (String, f32) {
    let effects = attack::attack(attacker, &victim(), &mut JavaRandom::new(1));
    effects
        .into_iter()
        .find_map(|effect| match effect {
            AttackEffect::Hurt { source, amount, .. } => Some((source.kind, amount)),
            _ => None,
        })
        .unwrap()
}

fn sound(name: &str) -> u32 {
    sound_id(name).unwrap()
}

fn smash_of(fall: f64) -> Smash {
    Smash {
        attacker: 1,
        attacker_pos: Vec3::new(0.5, Y, 0.5),
        fall_distance: fall,
        target: EntityRef::Player(2),
        target_box: victim().bounding_box,
    }
}

#[test]
fn smash_strictly_over_15() {
    assert!(!can_smash(1.5, false));
    assert!(can_smash(1.500_001, false));
    assert!(can_smash(1.6, false));
    assert!(!can_smash(3.0, true), "gliding never smashes");
    // At exactly 1.5: a critical hit only, with the player's source (X2 S11: 9).
    assert_eq!(
        hurt(&smasher(mace(), 1.5)),
        ("minecraft:player_attack".to_owned(), 9.0)
    );
    // A sword falling 3 blocks gets no bonus.
    let sword = smasher(tool("minecraft:iron_sword", &[]), 3.0);
    assert_eq!(hurt(&sword).0, "minecraft:player_attack");
}

#[test]
fn smash_bonus_table_s11() {
    for (fall, bonus) in [
        (1.6, 6.4),
        (3.0, 12.0),
        (5.0, 16.0),
        (5.5, 17.0),
        (8.0, 22.0),
        (10.0, 24.0),
    ] {
        assert!(
            (f64::from(attack_bonus(&mace(), fall)) - bonus).abs() < 1e-5,
            "{fall}"
        );
    }
    // X2 S11: (6 + bonus) × 1.5 with the mace_smash source.
    for (fall, dealt) in [
        (1.6, 18.6),
        (3.0, 27.0),
        (5.0, 33.0),
        (5.5, 34.5),
        (10.0, 45.0),
    ] {
        let (kind, amount) = hurt(&smasher(mace(), fall));
        assert_eq!(kind, SMASH_DAMAGE_TYPE);
        assert!((f64::from(amount) - dealt).abs() < 1e-4, "{fall}: {amount}");
    }
}

#[test]
fn density_bonus() {
    let density = tool("minecraft:mace", &[("minecraft:density", 5)]);
    // 12 + 0.5 × 5 × 3.
    assert_eq!(attack_bonus(&density, 3.0), 19.5);
    let (_, amount) = hurt(&smasher(density, 3.0));
    assert_eq!(amount, 38.25);
}

#[test]
fn heavy_sound_strictly_over_5() {
    assert_eq!(smash_sound(true, 5.0), sounds::GROUND);
    assert_eq!(smash_sound(true, 5.5), sounds::GROUND_HEAVY);
    assert_eq!(smash_sound(true, 1.6), sounds::GROUND);
    let world = MemoryWorld::new();
    let effects = hurt_enemy(&world, &smash_of(10.0), true);
    assert!(effects.contains(&AttackEffect::LevelSound {
        sound: sound(sounds::GROUND_HEAVY),
        except_attacker: false,
        volume: 1.0,
        pitch: 1.0,
    }));
}

#[test]
fn smash_air_for_airborne_victim() {
    let world = MemoryWorld::new();
    for fall in [3.0, 10.0] {
        let effects = hurt_enemy(&world, &smash_of(fall), false);
        assert_eq!(
            effects[1],
            AttackEffect::LevelSound {
                sound: sound(sounds::AIR),
                except_attacker: false,
                volume: 1.0,
                pitch: 1.0,
            }
        );
    }
}

#[test]
fn breach_reduction_fraction_s11() {
    // X2 S11: a diamond chestplate (armor 8, toughness 2) against 27: 25.272; Breach IV: 27.
    let fraction = armor_fraction(27.0, 8.0, 2.0);
    assert!((27.0 * (1.0 - fraction) - 25.272).abs() < 1e-4);
    let breach = tool("minecraft:mace", &[("minecraft:breach", 4)]);
    let source = attack::item_damage_source(&breach, 1, true);
    let effective = crate::enchant::modify_armor_effectiveness(
        &breach,
        Some(EntityRef::Player(2)),
        &source,
        fraction,
        &mut JavaRandom::new(0),
    )
    .clamp(0.0, 1.0);
    assert_eq!(effective, 0.0);
    assert_eq!(27.0 * (1.0 - effective), 27.0);
}

#[test]
fn attacker_motion_001_at_once() {
    // The smash effects in vanilla's order: the attacker's motion first (X2 S11's
    // `set_entity_motion` before the smash sound and the level event).
    let world = MemoryWorld::new();
    let effects = hurt_enemy(&world, &smash_of(3.0), true);
    assert_eq!(effects[0], AttackEffect::SmashAttacker);
    assert!(matches!(effects[1], AttackEffect::LevelSound { .. }));
    assert!(matches!(effects[2], AttackEffect::LevelEvent { .. }));
    assert_eq!(f64::from(ATTACKER_MOTION_Y), f64::from(0.01_f32));
    // The resolver orders the smash after the critical's sound and animation and before the
    // post-attack effects.
    let all = attack::attack(&smasher(mace(), 3.0), &victim(), &mut JavaRandom::new(1));
    let index = |pred: &dyn Fn(&AttackEffect) -> bool| all.iter().position(pred).unwrap();
    let crit = index(&|e| matches!(e, AttackEffect::Animate { action: 1, .. }));
    let smash = index(&|e| matches!(e, AttackEffect::Smash(_)));
    let post = index(&|e| matches!(e, AttackEffect::PostAttack { .. }));
    assert!(crit < smash && smash < post);
}

#[test]
fn level_event_2013_on_pos() {
    let world = MemoryWorld::new();
    let effects = hurt_enemy(&world, &smash_of(3.0), true);
    assert_eq!(
        effects[2],
        AttackEffect::LevelEvent {
            event: 2013,
            pos: BlockPos::new(2, 63, 0),
            data: 750,
        }
    );
}

#[test]
fn area_knockback_35_doubling() {
    let mut world = MemoryWorld::new();
    for (id, x, z) in [(1, 0.5, 0.5), (2, 2.5, 0.5), (3, 2.5, 2.5), (4, 2.5, 4.5)] {
        world.add_player(PlayerFacts::standing(id, Vec3::new(x, Y, z)));
    }
    // A spectator and a creative flier in range are never pushed.
    let mut spectator = PlayerFacts::standing(5, Vec3::new(3.5, Y, 0.5));
    spectator.spectator = true;
    world.add_player(spectator);
    let mut flier = PlayerFacts::standing(6, Vec3::new(1.5, Y, 1.5));
    flier.creative_flying = true;
    world.add_player(flier);
    let pushes = |fall: f64| -> Vec<(EntityRef, f64, f64, f64)> {
        hurt_enemy(&world, &smash_of(fall), true)
            .into_iter()
            .filter_map(|e| match e {
                AttackEffect::AreaPush {
                    target,
                    dx,
                    dz,
                    power,
                } => Some((target, dx, dz, power)),
                _ => None,
            })
            .collect()
    };
    // Only the Observer, 2 blocks south: not the attacker, the victim or the Witness (4).
    let normal = pushes(3.0);
    assert_eq!(normal.len(), 1);
    let (target, dx, dz, power) = normal[0];
    assert_eq!(target, EntityRef::Player(3));
    assert_eq!((dx, dz), (0.0, 1.0));
    assert_eq!(power, 1.5 * f64::from(0.7_f32));
    // Above 5: doubled.
    let heavy = pushes(5.5);
    assert_eq!(heavy[0].3, 2.0 * power);
    // X2 S11: (0, 0.7f on top of the motion, 1.05).
    let push = area_push(dx, dz, power, 0.0).unwrap();
    assert_eq!(push, Vec3::new(0.0, f64::from(0.7_f32), power));
    assert!((push.z - 1.05).abs() < 1e-6);
    // Full resistance: nothing.
    assert_eq!(area_push(dx, dz, power, 1.0), None);
}

/// `knockbackPredicate` has no alive test and `getEntitiesOfClass` returns a dying entity
/// still in the level: a cow at 0 health and a dead player beside the victim are pushed
/// like the living (a removed entity is not in the lookup at all).
#[test]
fn area_knockback_reaches_dying_entities() {
    let mut world = MemoryWorld::new();
    let mut dead = PlayerFacts::standing(3, Vec3::new(2.5, Y, 2.5));
    dead.alive = false;
    world.add_player(dead);
    let cow = world.add_mob("minecraft:cow", Vec3::new(2.5, Y, 2.5));
    match &mut world.context().entities.get_mut(cow).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob.living.health = 0.0,
        other => panic!("not a mob: {other:?}"),
    }
    let pushes: Vec<EntityRef> = hurt_enemy(&world, &smash_of(3.0), true)
        .into_iter()
        .filter_map(|e| match e {
            AttackEffect::AreaPush { target, .. } => Some(target),
            _ => None,
        })
        .collect();
    assert!(
        pushes.contains(&EntityRef::Stored(cow)),
        "the dying cow is pushed: {pushes:?}"
    );
    assert!(
        pushes.contains(&EntityRef::Player(3)),
        "the dead player is pushed: {pushes:?}"
    );
}

/// `MaceItem.knockback` over `getEntitiesOfClass(LivingEntity.class, …)`: a cow 2 blocks
/// south of the victim is pushed beside the player 2 blocks south, a cow beyond 3.5 blocks
/// is not, in query order.
#[test]
fn area_knockback_reaches_mobs() {
    let mut world = MemoryWorld::new();
    world.add_player(PlayerFacts::standing(3, Vec3::new(2.5, Y, 2.5)));
    let cow = world.add_mob("minecraft:cow", Vec3::new(2.5, Y, 2.5));
    let far = world.add_mob("minecraft:cow", Vec3::new(2.5, Y, 6.6));
    let pushes: Vec<(EntityRef, f64, f64)> = hurt_enemy(&world, &smash_of(3.0), true)
        .into_iter()
        .filter_map(|e| match e {
            AttackEffect::AreaPush { target, dx, dz, .. } => Some((target, dx, dz)),
            _ => None,
        })
        .collect();
    assert!(
        pushes.contains(&(EntityRef::Stored(cow), 0.0, 1.0)),
        "the cow is pushed south: {pushes:?}"
    );
    assert!(
        pushes.contains(&(EntityRef::Player(3), 0.0, 1.0)),
        "the player is pushed south: {pushes:?}"
    );
    assert!(
        !pushes
            .iter()
            .any(|(target, _, _)| *target == EntityRef::Stored(far)),
        "the far cow is out of reach: {pushes:?}"
    );
}

#[test]
fn mace_resets_fall_and_sets_impulse() {
    let all = attack::attack(&smasher(mace(), 3.0), &victim(), &mut JavaRandom::new(1));
    let reset = all
        .iter()
        .position(|e| *e == AttackEffect::ResetFallDistance)
        .unwrap();
    let durability = all
        .iter()
        .position(|e| matches!(e, AttackEffect::WeaponDamage { .. }))
        .unwrap();
    assert_eq!(
        reset + 1,
        durability,
        "postHurtEnemy: the reset, then durability"
    );
    // No smash, no reset.
    let plain = attack::attack(&smasher(mace(), 1.5), &victim(), &mut JavaRandom::new(1));
    assert!(!plain.contains(&AttackEffect::ResetFallDistance));
    assert!(!plain.iter().any(|e| matches!(e, AttackEffect::Smash(_))));
    // The impulse context the application sets: the lower impact, grace 40.
    let mut context = crate::living::impulse::ImpulseContext::default();
    context.set_lowest(Vec3::new(0.5, Y, 0.5), SMASH_GRACE);
    assert_eq!(context.impact, Some(Vec3::new(0.5, Y, 0.5)));
    assert_eq!(context.grace, 40);
}

#[test]
fn wind_burst_next_tick_at_attacker() {
    let weapon = tool("minecraft:mace", &[("minecraft:wind_burst", 1)]);
    let source = attack::item_damage_source(&weapon, 1, true);
    let victim_facts = EntityFacts::at(EntityRef::Player(2), Vec3::new(2.5, Y, 0.5));
    let mut attacker = EntityFacts::at(EntityRef::Player(1), Vec3::new(0.5, Y, 0.5));
    let mut random = JavaRandom::new(0);
    let mut level = JavaRandom::new(0);
    let mut post_attack = |attacker: &EntityFacts| {
        crate::enchant::post_attack_with(
            &weapon,
            &[],
            Some(&victim_facts),
            Some(attacker),
            &source,
            &mut level,
            &mut random,
        )
    };
    // Below 1.5 fallen: no burst.
    attacker.fall_distance = 1.4;
    assert!(post_attack(&attacker).is_empty());
    // Gliding: no burst.
    attacker.fall_distance = 3.0;
    attacker.fall_flying = true;
    assert!(post_attack(&attacker).is_empty());
    attacker.fall_flying = false;
    let effects = post_attack(&attacker);
    let [
        PostAttackEffect::Explode {
            target,
            effect,
            level,
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}");
    };
    assert_eq!(*target, PostAttackTarget::Attacker);
    let params = effect.params(*level, EntityRef::Player(1), attacker.pos);
    assert_eq!(params.center, Vec3::new(0.5, Y, 0.5));
    assert_eq!(params.radius, 3.5);
    assert_eq!(params.interaction, BlockInteraction::TriggerBlock);
    assert_eq!(params.source, None);
    assert_eq!(params.damage_source, None);
    assert!(!params.damage.damages_entities);
    assert_eq!(params.damage.knockback_multiplier, 1.2);
    assert_eq!(
        params.damage.immune_blocks,
        Some("minecraft:blocks_wind_charge_explosions")
    );
    assert_eq!(params.particles, ExplosionVisuals::WIND);
    assert!(
        !params.sets_impulse,
        "vanilla: no source entity, no impulse"
    );
    // Queued on the attacker, it explodes only when the attacker's living tick runs it.
    let mut world = MemoryWorld::new();
    let mut state = LivingState::new_player();
    queue_explosion(&mut state, params);
    assert!(world.context().events.entities.take().is_empty());
    let mut events = crate::living::LivingEvents::new();
    let mut ctx = TickCtx {
        world: &mut world,
        events: &mut events,
    };
    explode_pending(&mut state, &mut ctx);
    assert!(state.weapons.pending_explosions.is_empty());
    let outbox = world.context().events.entities.take();
    let explosion = outbox
        .iter()
        .find_map(|e| match e {
            EntityEvent::Explode(outcome) => Some(outcome),
            _ => None,
        })
        .unwrap();
    assert_eq!(explosion.center, Vec3::new(0.5, Y, 0.5));
    assert_eq!(explosion.radius, 3.5);
}

/// A bare living context over a world.
struct TickCtx<'a> {
    world: &'a mut MemoryWorld,
    events: &'a mut crate::living::LivingEvents,
}

impl LivingCtx for TickCtx<'_> {
    fn entity_id(&self) -> i32 {
        1
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn equipment(&self, slot: plank_items::components::equippable::EquipmentSlot) -> &ItemStack {
        static EMPTY: std::sync::OnceLock<ItemStack> = std::sync::OnceLock::new();
        let _ = slot;
        EMPTY.get_or_init(|| ItemStack::EMPTY)
    }

    fn abilities(&self) -> crate::living::Abilities {
        crate::living::Abilities::default()
    }

    fn events(&mut self) -> &mut crate::living::LivingEvents {
        self.events
    }
}

/// A silent attacker's smash: 26.3 plays it, 26.4 does not.
#[test]
fn a_silent_attackers_smash_sound_by_version() {
    use plank_data::{GameVersion, game_data};

    for (version, heard) in [(GameVersion::V26_3, true), (GameVersion::V26_4, false)] {
        game_data::with_version(version, || {
            let mut world = MemoryWorld::new();
            let mut attacker = PlayerFacts::standing(1, Vec3::new(0.5, Y, 0.5));
            attacker.silent = true;
            world.add_player(attacker);
            let played = hurt_enemy(&world, &smash_of(3.0), true)
                .iter()
                .any(|effect| matches!(effect, AttackEffect::LevelSound { .. }));
            assert_eq!(played, heard, "{version:?}");
        });
    }
}
