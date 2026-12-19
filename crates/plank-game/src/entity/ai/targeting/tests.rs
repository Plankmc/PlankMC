//! `TargetingConditions` (A3): the order of the checks, the visibility range and the
//! line-of-sight cache.

use plank_data::shapes::Aabb;
use plank_items::ItemId;
use plank_types::Vec3;

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::world::BlockWorld;

fn facts(entity: EntityRef, type_name: &str, x: f64) -> LivingFacts {
    LivingFacts {
        entity,
        type_id: crate::entity::types::type_id(type_name).expect("type"),
        pos: Vec3::new(x, 64.0, 0.5),
        eye_pos: Vec3::new(x, 65.62, 0.5),
        bounding_box: Aabb::default(),
        alive: true,
        spectator: false,
        creative: false,
        invulnerable: false,
        is_player: matches!(entity, EntityRef::Player(_)),
        baby: false,
        in_water: false,
        sprinting: false,
        invisible: false,
        silent: false,
        sneaking: false,
        head: ItemId::AIR,
        hands: [ItemId::AIR; 2],
        in_love: false,
        last_hurt_by: None,
    }
}

fn harness() -> Harness {
    Harness::new("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5))
}

fn player_at(x: f64) -> LivingFacts {
    facts(EntityRef::Player(100), "minecraft:player", x)
}

fn test(h: &mut Harness, conditions: TargetingConditions, target: &LivingFacts) -> bool {
    let mut sensing = std::mem::take(&mut h.sensing);
    let answer = h.mob(|mob| conditions.test(mob, Some(&mut sensing), target));
    h.sensing = sensing;
    answer
}

#[test]
fn can_attack_rules() {
    let player = player_at(3.5);
    assert!(can_attack_on(2, &player));
    assert!(!can_attack_on(0, &player));
    let cow = facts(EntityRef::Stored(5), "minecraft:cow", 3.5);
    assert!(can_attack_on(0, &cow));
    let ghast = facts(EntityRef::Stored(6), "minecraft:ghast", 3.5);
    assert!(!can_attack_on(2, &ghast));
    for change in [
        |f: &mut LivingFacts| f.invulnerable = true,
        |f: &mut LivingFacts| f.spectator = true,
        |f: &mut LivingFacts| f.alive = false,
        |f: &mut LivingFacts| f.creative = true,
    ] {
        let mut target = player;
        change(&mut target);
        assert!(!can_attack_on(2, &target));
    }
    // Only a player's creative abilities protect it.
    let mut creative_cow = cow;
    creative_cow.creative = true;
    assert!(can_attack_on(2, &creative_cow));
}

#[test]
fn visibility_percent_factors() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let zombie = crate::entity::types::type_id("minecraft:zombie").expect("zombie");
    let skeleton = crate::entity::types::type_id("minecraft:skeleton").expect("skeleton");
    let mut target = player_at(3.5);
    assert_eq!(visibility_percent_with(&target, 0.0, zombie), 1.0);
    target.sneaking = true;
    assert_eq!(visibility_percent_with(&target, 0.0, zombie), 0.8);
    target.sneaking = false;
    target.invisible = true;
    // No armour counts as 0.1 cover.
    assert_eq!(
        visibility_percent_with(&target, 0.0, zombie),
        0.7 * f64::from(0.1_f32)
    );
    assert_eq!(visibility_percent_with(&target, 0.5, zombie), 0.35);
    target.invisible = false;
    target.head = ItemId::from_name("minecraft:zombie_head").expect("zombie head");
    assert_eq!(visibility_percent_with(&target, 0.0, zombie), 0.5);
    assert_eq!(visibility_percent_with(&target, 0.0, skeleton), 1.0);
    target.head = ItemId::from_name("minecraft:skeleton_skull").expect("skull");
    assert_eq!(visibility_percent_with(&target, 0.0, skeleton), 0.5);
}

#[test]
fn range_uses_the_visibility_and_a_minimum_of_two() {
    let mut h = harness();
    let target = player_at(3.5);
    h.sensing.seen.push(target.entity.id());
    let combat = TargetingConditions::combat();
    assert!(test(&mut h, combat, &target));
    assert!(test(&mut h, combat.range(3.0), &target));
    assert!(!test(&mut h, combat.range(2.9), &target));
    // A range of 0 or less means any distance.
    assert!(test(&mut h, combat.range(0.0), &target));
    let mut sneaking = target;
    sneaking.sneaking = true;
    assert!(!test(&mut h, combat.range(3.5), &sneaking));
    assert!(test(&mut h, combat.range(3.8), &sneaking));
    assert!(test(
        &mut h,
        combat.range(3.5).ignore_invisibility_testing(),
        &sneaking
    ));
    // Invisible: the range shrinks to 0.07, but never below 2 blocks.
    let mut invisible = player_at(2.4);
    invisible.invisible = true;
    assert!(test(&mut h, combat.range(16.0), &invisible));
    let mut invisible = player_at(2.6);
    invisible.invisible = true;
    assert!(!test(&mut h, combat.range(16.0), &invisible));
}

#[test]
fn combat_and_non_combat() {
    let mut h = harness();
    let mut target = player_at(3.5);
    h.sensing.seen.push(target.entity.id());
    target.invulnerable = true;
    assert!(!test(&mut h, TargetingConditions::combat(), &target));
    assert!(test(&mut h, TargetingConditions::non_combat(), &target));
    // Spectators and the dead are never seen.
    target.spectator = true;
    assert!(!test(&mut h, TargetingConditions::non_combat(), &target));
    h.world.context().environment.difficulty = 0;
    let player = player_at(3.5);
    assert!(!test(&mut h, TargetingConditions::combat(), &player));
    assert!(test(&mut h, TargetingConditions::non_combat(), &player));
}

#[test]
fn selector_self_and_line_of_sight() {
    let mut h = harness();
    let target = player_at(3.5);
    let only_babies = TargetingConditions::combat().selector(|facts| facts.baby);
    h.sensing.seen.push(target.entity.id());
    assert!(!test(&mut h, only_babies, &target));
    let mut baby = target;
    baby.baby = true;
    assert!(test(&mut h, only_babies, &baby));
    // The mob never targets itself.
    let id = h.id;
    let itself = facts(EntityRef::Stored(id), "minecraft:zombie", 0.5);
    assert!(!test(&mut h, TargetingConditions::non_combat(), &itself));
    // The sensing cache decides the line of sight; ignoring it skips the cache.
    h.sensing.clear();
    h.sensing.unseen.push(target.entity.id());
    assert!(!test(&mut h, TargetingConditions::combat(), &target));
    assert!(test(
        &mut h,
        TargetingConditions::combat().ignore_line_of_sight(),
        &target
    ));
    // Without a sensing (not a mob's goal) the line of sight is not checked.
    let unchecked = h.mob(|mob| TargetingConditions::combat().test(mob, None, &target));
    assert!(unchecked);
}

#[test]
fn invisible_stored_mobs_count_their_armour() {
    let mut h = harness();
    let cow = h.world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 0.5));
    let mut target = facts(EntityRef::Stored(cow), "minecraft:cow", 1.5);
    target.invisible = true;
    let bare = h.mob(|mob| visibility_percent(mob, &target));
    assert_eq!(bare, 0.7 * f64::from(0.1_f32));
    let helmet = plank_items::ItemStack::of(
        ItemId::from_name("minecraft:iron_helmet").expect("helmet"),
        1,
    );
    if let Some(entity) = h.world.context().entities.get_mut(cow)
        && let EntityKind::Mob(mob) = &mut entity.kind
    {
        mob.mob.equipment.set(EquipmentSlot::Head, helmet);
    }
    let covered = h.mob(|mob| visibility_percent(mob, &target));
    assert_eq!(covered, 0.7 * f64::from(0.25_f32));
}
