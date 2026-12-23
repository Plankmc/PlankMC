//! ZS's pickup suite (M2.3).

use std::sync::Arc;

use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::*;
use crate::entity::mob::Mob;
use crate::entity::players::NoPlayers;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn mob(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).expect("the mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).expect("the mob").kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn item(name: &str, count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

fn drop_item(world: &mut MemoryWorld, stack: ItemStack, at: Vec3) -> i32 {
    let spec = SpawnSpec {
        pos: [at.x, at.y, at.z],
        motion: [0.0; 3],
        pickup_delay: 0,
        thrower: None,
    };
    let id = world.context().entity_ids.next();
    crate::entity::add_fresh_entity(world, item::new_entity(id, 1, stack, &spec, 0.0))
}

fn looter(world: &mut MemoryWorld, name: &str) -> i32 {
    let id = world.add_mob(name, AT);
    mob_mut(world, id).mob.can_pick_up_loot = true;
    id
}

fn run(world: &mut MemoryWorld, id: i32) {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    tick(&mut cx);
}

/// A mob picking up a player-thrown item fires `thrown_item_picked_up_by_entity` for the
/// thrower, with the item and the picking mob as the entity.
#[test]
fn mob_pickup_of_a_thrown_item_awards_its_thrower() {
    let mut world = MemoryWorld::new();
    let awards = crate::award::RecordingAwards::default();
    world.context().award = Box::new(awards.clone());
    world.add_player(crate::world::PlayerFacts::standing(
        9,
        Vec3::new(-3.5, 64.0, 0.5),
    ));
    let zombie = looter(&mut world, "minecraft:zombie");
    let spec = SpawnSpec {
        pos: [1.2, 64.0, 0.5],
        motion: [0.0; 3],
        pickup_delay: 0,
        thrower: Some(9),
    };
    let sword_id = world.context().entity_ids.next();
    let sword = crate::entity::add_fresh_entity(
        &mut world,
        item::new_entity(sword_id, 1, item("minecraft:iron_sword", 1), &spec, 0.0),
    );
    run(&mut world, zombie);
    let recorded = awards.facts.lock().unwrap().clone();
    let thrown: Vec<_> = recorded
        .into_iter()
        .filter(|(_, trigger, _)| *trigger == "minecraft:thrown_item_picked_up_by_entity")
        .collect();
    assert_eq!(thrown.len(), 1, "{thrown:?}");
    let (player, _, facts) = &thrown[0];
    assert_eq!(*player, 9);
    assert_eq!(
        facts.item.as_ref().unwrap().item().name(),
        "minecraft:iron_sword"
    );
    assert_eq!(
        facts.entity.as_ref().unwrap().entity_type,
        "minecraft:zombie"
    );
    let _ = sword;
}

/// A zombie picks up a sword next to it: the main hand, a guaranteed drop, persistence, the
/// take animation, the item gone.
#[test]
fn zombie_picks_up_a_sword() {
    let mut world = MemoryWorld::new();
    let zombie = looter(&mut world, "minecraft:zombie");
    let sword = drop_item(
        &mut world,
        item("minecraft:iron_sword", 1),
        Vec3::new(1.2, 64.0, 0.5),
    );
    run(&mut world, zombie);
    let record = mob(&world, zombie);
    assert_eq!(
        record
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .item()
            .name(),
        "minecraft:iron_sword"
    );
    assert!(record.mob.drop_chances.get(EquipmentSlot::Mainhand) > 1.0);
    assert!(record.mob.persistence_required);
    assert!(world.context_ref().entities.get(sword).is_none());
    assert!(
        world
            .context()
            .events
            .entities
            .take()
            .into_iter()
            .any(|e| matches!(
                e,
                EntityEvent::TakeItem { item, amount: 1, .. } if item == sword
            ))
    );
}

/// No pickup without `CanPickUpLoot`, without `mob_griefing`, or for an unwanted item.
#[test]
fn pickup_gates() {
    let mut world = MemoryWorld::new();
    let zombie = world.add_mob("minecraft:zombie", AT);
    let sword = drop_item(&mut world, item("minecraft:iron_sword", 1), AT);
    run(&mut world, zombie);
    assert!(world.context_ref().entities.get(sword).is_some());
    mob_mut(&mut world, zombie).mob.can_pick_up_loot = true;
    world.context().rules.mob_griefing = false;
    run(&mut world, zombie);
    assert!(world.context_ref().entities.get(sword).is_some());
    world.context().rules.mob_griefing = true;
    let ink = drop_item(&mut world, item("minecraft:glow_ink_sac", 1), AT);
    run(&mut world, zombie);
    assert!(world.context_ref().entities.get(ink).is_some());
}

/// Better armour replaces worn armour; worse armour falls back to an empty main hand.
#[test]
fn armour_replaces_by_defense() {
    let mut world = MemoryWorld::new();
    let zombie = looter(&mut world, "minecraft:zombie");
    mob_mut(&mut world, zombie)
        .mob
        .equipment
        .set(EquipmentSlot::Head, item("minecraft:leather_helmet", 1));
    drop_item(&mut world, item("minecraft:iron_helmet", 1), AT);
    run(&mut world, zombie);
    assert_eq!(
        mob(&world, zombie)
            .mob
            .equipment
            .get(EquipmentSlot::Head)
            .item()
            .name(),
        "minecraft:iron_helmet"
    );
    drop_item(&mut world, item("minecraft:leather_helmet", 1), AT);
    run(&mut world, zombie);
    let record = mob(&world, zombie);
    assert_eq!(
        record.mob.equipment.get(EquipmentSlot::Head).item().name(),
        "minecraft:iron_helmet"
    );
    assert_eq!(
        record
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .item()
            .name(),
        "minecraft:leather_helmet"
    );
}

/// A skeleton keeps its bow (preferred weapons) and refuses spears.
#[test]
fn skeleton_keeps_its_bow() {
    let mut world = MemoryWorld::new();
    let skeleton = looter(&mut world, "minecraft:skeleton");
    mob_mut(&mut world, skeleton)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, item("minecraft:bow", 1));
    let sword = drop_item(&mut world, item("minecraft:diamond_sword", 1), AT);
    let spear = drop_item(&mut world, item("minecraft:iron_spear", 1), AT);
    run(&mut world, skeleton);
    assert_eq!(
        mob(&world, skeleton)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .item()
            .name(),
        "minecraft:bow"
    );
    assert!(world.context_ref().entities.get(sword).is_some());
    assert!(world.context_ref().entities.get(spear).is_some());
}

/// Paper: a cancelled `entity.pickup_item` leaves the item; a stack in the main hand is taken
/// whole.
#[test]
fn pickup_hook_and_stacks() {
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityPickupItem, Answer::Cancel);
    world.context().hooks = hooks.clone();
    let zombie = looter(&mut world, "minecraft:zombie");
    let bread = drop_item(&mut world, item("minecraft:bread", 7), AT);
    run(&mut world, zombie);
    assert_eq!(hooks.calls_of(HookId::EntityPickupItem).len(), 1);
    assert!(world.context_ref().entities.get(bread).is_some());
    hooks.allow(HookId::EntityPickupItem);
    run(&mut world, zombie);
    assert!(world.context_ref().entities.get(bread).is_none());
    assert_eq!(
        mob(&world, zombie)
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .count(),
        7
    );
}

/// The swapped-out item drops when `max(E.nextFloat() − 0.1, 0)` is below its chance (a
/// guaranteed drop always), through `entity.drop_item`.
#[test]
fn replaced_item_drops() {
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    let zombie = looter(&mut world, "minecraft:zombie");
    let record = mob_mut(&mut world, zombie);
    record
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, item("minecraft:wooden_sword", 1));
    record.mob.drop_chances.set(EquipmentSlot::Mainhand, 2.0);
    drop_item(&mut world, item("minecraft:iron_sword", 1), AT);
    run(&mut world, zombie);
    assert_eq!(hooks.calls_of(HookId::EntityDropItem).len(), 1);
    let dropped = world.context_ref().entities.iter().any(|e| {
        matches!(&e.kind, EntityKind::Item(item) if item.stack().item().name() == "minecraft:wooden_sword")
    });
    assert!(dropped);
}

/// Runs one direct equip of `stack` on mob `id` and returns what was equipped.
fn run_equip(world: &mut MemoryWorld, id: i32, stack: ItemStack) -> ItemStack {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    equip_stack(&mut cx, stack)
}

/// The drop-chance draw belongs to the occupied-slot path only: an empty slot draws
/// nothing, an occupied slot draws exactly one float before any drop roll decides,
/// and a refused equip draws nothing and marks nothing.
#[test]
fn equip_draws_the_drop_chance_only_for_an_occupied_slot() {
    use crate::util::java_random::JavaRandom;

    // Empty main hand: no draw, the equip lands, and the mob is marked persistent
    // with a guaranteed drop chance.
    let mut world = MemoryWorld::new();
    let zombie = looter(&mut world, "minecraft:zombie");
    world.context().entity_random = JavaRandom::new(5);
    let before = world.context_ref().entity_random.state();
    let equipped = run_equip(&mut world, zombie, item("minecraft:bread", 3));
    assert_eq!(equipped.count(), 3);
    assert_eq!(
        world.context_ref().entity_random.state(),
        before,
        "empty slot"
    );
    let record = mob(&world, zombie);
    assert_eq!(record.mob.equipment.get(EquipmentSlot::Mainhand).count(), 3);
    assert_eq!(record.mob.drop_chances.get(EquipmentSlot::Mainhand), 2.0);
    assert!(record.mob.persistence_required);

    // Occupied main hand with a zero drop chance: exactly one float is drawn (the
    // roll that cannot drop), no item entity appears, the better sword is worn.
    let mut world = MemoryWorld::new();
    let zombie = looter(&mut world, "minecraft:zombie");
    world
        .context()
        .entities
        .get_mut(zombie)
        .unwrap()
        .base
        .silent = true;
    {
        let record = mob_mut(&mut world, zombie);
        record
            .mob
            .equipment
            .set(EquipmentSlot::Mainhand, item("minecraft:wooden_sword", 1));
        record.mob.drop_chances.set(EquipmentSlot::Mainhand, 0.0);
    }
    world.context().entity_random = JavaRandom::new(5);
    let equipped = run_equip(&mut world, zombie, item("minecraft:iron_sword", 1));
    assert_eq!(equipped.item().name(), "minecraft:iron_sword");
    let mut expected = JavaRandom::new(5);
    let _ = expected.next_float();
    assert_eq!(
        world.context_ref().entity_random.state(),
        expected.state(),
        "one drop-chance float"
    );
    assert!(
        !world.context_ref().entities.iter().any(|e| matches!(
            &e.kind,
            EntityKind::Item(item) if item.stack().item().name() == "minecraft:wooden_sword"
        )),
        "a zero chance never drops the old sword"
    );

    // Refused (bread does not replace bread): no draw, neither mark moves.
    let mut world = MemoryWorld::new();
    let zombie = looter(&mut world, "minecraft:zombie");
    world
        .context()
        .entities
        .get_mut(zombie)
        .unwrap()
        .base
        .silent = true;
    mob_mut(&mut world, zombie)
        .mob
        .equipment
        .set(EquipmentSlot::Mainhand, item("minecraft:bread", 1));
    world.context().entity_random = JavaRandom::new(5);
    let before = world.context_ref().entity_random.state();
    let equipped = run_equip(&mut world, zombie, item("minecraft:bread", 1));
    assert!(equipped.is_empty());
    assert_eq!(
        world.context_ref().entity_random.state(),
        before,
        "refused equip"
    );
    let record = mob(&world, zombie);
    assert!(!record.mob.persistence_required);
    assert_eq!(record.mob.equipment.get(EquipmentSlot::Mainhand).count(), 1);
}

/// A missing equip sound draws no seed; a present one draws exactly one.
#[test]
fn a_missing_equip_sound_draws_no_seed() {
    use plank_items::components::ComponentValue;
    use plank_items::components::equippable::Equippable;

    use crate::util::java_random::JavaRandom;

    let mut world = MemoryWorld::new();
    let zombie = looter(&mut world, "minecraft:zombie");
    world.context().entity_random = JavaRandom::new(5);

    let mut quiet = item("minecraft:diamond_boots", 1);
    let Some(ComponentValue::Equippable(equippable)) =
        quiet.get(ComponentType::EQUIPPABLE).cloned()
    else {
        panic!("boots are equippable")
    };
    let quiet_equippable = Equippable {
        equip_sound: None,
        ..(*equippable).clone()
    };
    quiet.set(
        ComponentType::EQUIPPABLE,
        ComponentValue::Equippable(Arc::new(quiet_equippable)),
    );

    let before = world.context_ref().entity_random.state();
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: zombie,
        };
        set_item_slot(
            &mut cx,
            EquipmentSlot::Feet,
            &ItemStack::EMPTY,
            quiet.clone(),
        );
    }
    assert_eq!(
        world.context_ref().entity_random.state(),
        before,
        "no sound, no seed"
    );

    let loud = item("minecraft:diamond_boots", 1);
    let before = world.context_ref().entity_random.state();
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: zombie,
        };
        set_item_slot(&mut cx, EquipmentSlot::Feet, &quiet, loud);
    }
    assert_ne!(
        world.context_ref().entity_random.state(),
        before,
        "a present sound draws its seed"
    );
}

/// A mount screen putting a saddle on a horse plays the horse's saddle sound twice and posts
/// `equip` twice.
#[test]
fn a_screen_saddle_sounds_and_posts_twice() {
    use crate::world::game_event::GameEvent;

    plank_mojang::testing::install_registries().expect("official server jar");
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:horse", AT);
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count = 1;
    let saddle = item("minecraft:saddle", 1);
    mob_mut(&mut world, id)
        .mob
        .equipment
        .set(EquipmentSlot::Saddle, saddle.clone());
    world.listen(plank_types::BlockPos::new(0, 64, 0), 16);
    world.take_game_events();
    let _ = world.context().events.entities.take();
    announce_screen_change(
        &mut world,
        id,
        EquipmentSlot::Saddle,
        &ItemStack::EMPTY,
        &saddle,
        1,
    );
    let posts: Vec<GameEvent> = world.take_game_events().iter().map(|p| p.event).collect();
    assert_eq!(posts, [GameEvent::EQUIP, GameEvent::EQUIP]);
    let horse_saddle =
        crate::entity::mob::sounds::sound_id("minecraft:entity.horse.saddle").expect("sound");
    let sounds: Vec<u32> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect();
    assert_eq!(sounds, [horse_saddle, horse_saddle]);
}

/// `AbstractSkeleton.wantsToPickUp` refuses a spear for every skeleton kind; a zombie takes
/// one.
#[test]
fn no_skeleton_takes_a_spear() {
    let spear = crate::loot::tests::tool("minecraft:iron_spear", &[]);
    let takes = |kind: &str| {
        let type_id = crate::entity::types::type_id(kind).expect("a type");
        super::wants_to_pick_up(type_id, &spear)
    };
    for kind in [
        "skeleton",
        "stray",
        "bogged",
        "parched",
        "wither_skeleton",
        "drowned",
    ] {
        assert!(!takes(&format!("minecraft:{kind}")), "{kind}");
    }
    assert!(takes("minecraft:zombie"));
}
