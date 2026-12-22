//! Game events posted by animals.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_items::ItemId;
use plank_types::{BlockPos, Vec3};

use super::{abstract_nautilus, camel, wolf};
use crate::entity::mob::species::Species;
use crate::entity::mob::{Mob, MobCtx, kinds};
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;
use crate::world::game_event::GameEvent;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn item(name: &str) -> ItemId {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemId::from_name(name).unwrap()
}

/// A level with one mob of `type_name`, a player holding `hand` and a listener.
fn level(type_name: &str, hand: &str) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(9.5, 64.0, 8.5));
    facts.hands[0] = item(hand);
    world.add_player(facts);
    let id = world.add_mob(type_name, AT);
    world.listen(BlockPos::new(8, 64, 8), 16);
    world.take_game_events();
    (world, id)
}

fn with_mob<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
    let mut players = NoPlayers;
    f(&mut MobCtx {
        world,
        players: &mut players,
        id,
    })
}

fn interact(world: &mut MemoryWorld, id: i32) {
    with_mob(world, id, |cx| {
        kinds::interact(cx, PLAYER, Hand::Main);
    });
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// Past its first tick, so a changed equipment slot is announced.
fn ticked(world: &mut MemoryWorld, id: i32) {
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count = 1;
}

/// The events posted since the last call, each at the mob with the mob as its source, but
/// for the player's click on it.
fn posted(world: &mut MemoryWorld, id: i32) -> Vec<GameEvent> {
    world
        .take_game_events()
        .iter()
        .map(|post| {
            assert_eq!(post.origin, AT);
            let source = if post.event == GameEvent::ENTITY_INTERACT {
                EntityRef::Player(PLAYER)
            } else {
                EntityRef::Stored(id)
            };
            assert_eq!(post.context.source, Some(source));
            post.event
        })
        .collect()
}

/// Sitting down, standing up and the instant stand-up each announce themselves; a camel
/// already in the pose does nothing.
#[test]
fn a_camel_announces_its_pose_changes() {
    let (mut world, id) = level("minecraft:camel", "minecraft:air");
    world.set_game_time(1000);
    with_mob(&mut world, id, camel::sit_down);
    assert_eq!(posted(&mut world, id), [GameEvent::ENTITY_ACTION]);
    with_mob(&mut world, id, camel::sit_down);
    assert_eq!(posted(&mut world, id), []);
    with_mob(&mut world, id, camel::stand_up);
    assert_eq!(posted(&mut world, id), [GameEvent::ENTITY_ACTION]);
    with_mob(&mut world, id, camel::stand_up);
    assert_eq!(posted(&mut world, id), []);
    with_mob(&mut world, id, camel::stand_up_instantly);
    assert_eq!(posted(&mut world, id), [GameEvent::ENTITY_ACTION]);
}

#[test]
fn a_dashing_camel_announces_the_dash() {
    let (mut world, id) = level("minecraft:camel", "minecraft:air");
    with_mob(&mut world, id, |cx| camel::handle_start_jump(cx, 1.0));
    assert_eq!(posted(&mut world, id), [GameEvent::ENTITY_ACTION]);
}

/// `Camel.handleEating`: the event only when the cactus did something.
#[test]
fn a_camel_announces_a_meal_that_did_something() {
    let (mut world, id) = level("minecraft:camel", "minecraft:cactus");
    // A meal that did something also takes the click (`Mob.interact`).
    let meal = [GameEvent::EAT, GameEvent::ENTITY_INTERACT];
    interact(&mut world, id);
    assert_eq!(posted(&mut world, id), meal, "falls in love");
    interact(&mut world, id);
    assert_eq!(posted(&mut world, id), [], "in love, grown, full health");
    mob_mut(&mut world, id).living.health = 1.0;
    interact(&mut world, id);
    assert_eq!(posted(&mut world, id), meal);
}

/// `Wolf.tick`: the shake announces itself on its first frame only.
#[test]
fn a_wolf_announces_the_start_of_its_shake() {
    let (mut world, id) = level("minecraft:wolf", "minecraft:air");
    if let Species::Wolf(data) = &mut mob_mut(&mut world, id).species {
        data.is_shaking = true;
    }
    with_mob(&mut world, id, wolf::post_tick);
    assert_eq!(posted(&mut world, id), [GameEvent::ENTITY_ACTION]);
    with_mob(&mut world, id, wolf::post_tick);
    assert_eq!(posted(&mut world, id), []);
}

#[test]
fn wolf_armor_put_on_by_the_owner_is_an_equip() {
    let (mut world, id) = level("minecraft:wolf", "minecraft:wolf_armor");
    if let Species::Wolf(data) = &mut mob_mut(&mut world, id).species {
        data.tame
            .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
        data.tame.tame = true;
    }
    ticked(&mut world, id);
    interact(&mut world, id);
    assert_eq!(
        posted(&mut world, id),
        [GameEvent::EQUIP, GameEvent::ENTITY_INTERACT]
    );
}

#[test]
fn nautilus_armor_put_on_by_hand_is_an_equip() {
    let (mut world, id) = level("minecraft:nautilus", "minecraft:copper_nautilus_armor");
    if let Species::Nautilus(data) = &mut mob_mut(&mut world, id).species {
        data.base.tame.tame = true;
    }
    ticked(&mut world, id);
    interact(&mut world, id);
    assert_eq!(
        posted(&mut world, id),
        [GameEvent::EQUIP, GameEvent::ENTITY_INTERACT]
    );
}

#[test]
fn a_dashing_nautilus_announces_the_dash() {
    let (mut world, id) = level("minecraft:nautilus", "minecraft:air");
    with_mob(&mut world, id, |cx| {
        abstract_nautilus::handle_start_jump(cx, 1.0);
    });
    assert_eq!(posted(&mut world, id), [GameEvent::ENTITY_ACTION]);
}

#[test]
fn horse_armor_put_on_by_hand_is_an_equip() {
    let (mut world, id) = level("minecraft:horse", "minecraft:iron_horse_armor");
    // An untamed horse gets angry at a held item instead.
    if let Species::Horse(data) = &mut mob_mut(&mut world, id).species {
        data.tame.tame = true;
    }
    ticked(&mut world, id);
    interact(&mut world, id);
    assert_eq!(
        posted(&mut world, id),
        [GameEvent::EQUIP, GameEvent::ENTITY_INTERACT]
    );
}

/// `MushroomCow.mobInteract`: the shear event comes from where the mooshroom stood, with the
/// player as its source.
#[test]
fn shearing_a_mooshroom_is_the_players_shear() {
    let (mut world, id) = level("minecraft:mooshroom", "minecraft:shears");
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(9.5, 64.0, 8.5));
    facts.hands[0] = item("minecraft:shears");
    facts.sneaking = true;
    world.set_players(vec![facts]);
    interact(&mut world, id);
    let shears: Vec<_> = world
        .take_game_events()
        .into_iter()
        .filter(|post| post.event == GameEvent::SHEAR)
        .collect();
    assert_eq!(shears.len(), 1);
    assert_eq!(shears[0].origin, AT);
    assert_eq!(shears[0].context.source, Some(EntityRef::Player(PLAYER)));
    assert!(shears[0].context.source_flags.stepping_carefully);
    assert!(!shears[0].context.source_flags.spectator);
}

/// Body armor put on by hand is heard: the item's equip sound.
#[test]
fn body_armor_put_on_by_hand_plays_its_equip_sound() {
    use crate::entity::events::EntityEvent;
    use plank_items::ItemStack;
    use plank_items::registry::Holder;

    for (mob, armor) in [
        ("minecraft:wolf", "minecraft:wolf_armor"),
        ("minecraft:horse", "minecraft:iron_horse_armor"),
        ("minecraft:nautilus", "minecraft:copper_nautilus_armor"),
    ] {
        let (mut world, id) = level(mob, armor);
        match &mut mob_mut(&mut world, id).species {
            Species::Wolf(data) => {
                data.tame
                    .set_owner(Some(u128::from(PLAYER.cast_unsigned())));
                data.tame.tame = true;
            }
            Species::Horse(data) => data.tame.tame = true,
            Species::Nautilus(data) => data.base.tame.tame = true,
            _ => panic!("no body armor: {mob}"),
        }
        ticked(&mut world, id);
        world.context().events.entities.take();
        interact(&mut world, id);
        let stack = ItemStack::of(item(armor), 1);
        let equippable = crate::menu::slot::equippable(&stack).unwrap();
        let Some(Holder::Reference(sound)) = equippable.equip_sound.as_ref() else {
            panic!("a registry sound: {armor}");
        };
        let heard = world
            .context()
            .events
            .entities
            .events()
            .iter()
            .filter(
                |event| matches!(event, EntityEvent::Sound { sound: id, .. } if *id == sound.id()),
            )
            .count();
        assert_eq!(heard, 1, "{mob}");
    }
}
