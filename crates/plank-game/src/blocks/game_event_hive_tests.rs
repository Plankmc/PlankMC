//! Game events posted by hives, candles and the mobs that change blocks.

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_items::ItemId;
use plank_items::ItemStack;
use plank_nbt::Compound;
use plank_types::{BlockPos, GameMode, Vec3};

use crate::block_entity::beehive::{Occupant, add_occupant, ticker};
use crate::block_entity::{LiveState, with_live};
use crate::blocks::sign::SignEditors;
use crate::entity::{Entity, EntityRef, types};
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{ContainerUse, UseContext};
use crate::loot::random::LegacyRandom;
use crate::redstone::interact::testing::{p, sw};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, SourceFlags, block_center};
use crate::world::memory::{GameEventPost, MemoryWorld};
use crate::world::{BlockWorld, Direction};

const PLAYER: i32 = 7;

/// A world that records the events posted around the origin.
fn listening() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.listen(p(3, 64, 3), 16);
    world
}

/// The origins and contexts of the `event` posts among `posts`.
fn of_event(posts: &[GameEventPost], event: GameEvent) -> Vec<(Vec3, GameEventContext)> {
    posts
        .iter()
        .filter(|post| post.event == event)
        .map(|post| (post.origin, post.context))
        .collect()
}

fn item(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(&format!("minecraft:{name}")).unwrap(), 1)
}

/// A click on the block at `pos` with `held` in the main hand by a player who is sneaking or
/// not.
fn click_hive(world: &mut MemoryWorld, pos: BlockPos, held: &mut ItemStack, sneaking: bool) {
    let who = Placer {
        entity_id: PLAYER,
        uuid: 0xAB,
        mode: GameMode::Survival,
        yaw: 0.0,
        pitch: 60.0,
        eyes: Vec3::new(0.5, 66.0, -1.5),
        feet: Vec3::new(0.5, 64.4, -1.5),
        secondary_use: sneaking,
        op_level: 0,
    };
    let mut signs = SignEditors::new();
    let mut random = LegacyRandom::new(1);
    let mut no_containers = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
    let containers: &mut ContainerUse<'_> = &mut no_containers;
    let mut context = UseContext {
        luck: 0.0,
        fall_flying: false,
        placer: &who,
        signs: &mut signs,
        random: &mut random,
        containers,
        sequences: None,
        hotbar: None,
    };
    let hit = Hit {
        pos,
        face: Direction::Up,
        location: Vec3::new(0.5, 64.9, 0.5),
        inside: false,
    };
    let state = world.state(pos);
    crate::blocks::beehive::use_item_on(world, &mut context, Hand::Main, held, state, hit).unwrap();
}

/// A hive at `pos` holding one bee without AI, `nectar` or not, ready to leave.
fn hive_with_bee(world: &mut MemoryWorld, pos: BlockPos, honey: &str, nectar: bool) {
    world.set_block_default(
        pos,
        sw("beehive", &[("facing", "north"), ("honey_level", honey)]),
        UpdateFlags::ALL,
    );
    with_live(world, pos, |_, live| {
        let LiveState::Beehive(hive) = &mut live.state else {
            panic!("not a hive");
        };
        let mut data = Compound::new();
        data.insert("id", "minecraft:bee");
        data.insert("NoAI", true);
        data.insert("HasNectar", nectar);
        hive.stored.push(Occupant {
            entity_data: data,
            ticks_in_hive: 700,
            min_ticks_in_hive: 600,
            exit_tick_counter: 700,
        });
    })
    .unwrap();
}

/// The one bee of the level.
fn bee_of(world: &MemoryWorld) -> i32 {
    let bees: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| entity.base.type_id == types::type_id("minecraft:bee").unwrap())
        .map(Entity::id)
        .collect();
    assert_eq!(bees.len(), 1, "{bees:?}");
    bees[0]
}

#[test]
fn shearing_a_full_hive_posts_shear_before_the_bees_leave() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    hive_with_bee(&mut world, pos, "5", false);
    let mut held = item("shears");
    click_hive(&mut world, pos, &mut held, true);
    let posts = world.take_game_events();
    let sneaking = GameEventContext::of(EntityRef::Player(PLAYER)).with_flags(SourceFlags {
        stepping_carefully: true,
        ..SourceFlags::default()
    });
    assert_eq!(
        of_event(&posts, GameEvent::SHEAR),
        [(block_center(pos), sneaking)]
    );
    let order: Vec<GameEvent> = posts
        .iter()
        .map(|post| post.event)
        .filter(|event| [GameEvent::SHEAR, GameEvent::BLOCK_CHANGE].contains(event))
        .collect();
    assert_eq!(order, [GameEvent::SHEAR, GameEvent::BLOCK_CHANGE]);
}

#[test]
fn bottling_a_full_hive_posts_fluid_pickup() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    world.put(pos, sw("beehive", &[("honey_level", "5")]));
    let mut held = item("glass_bottle");
    click_hive(&mut world, pos, &mut held, false);
    let posts = world.take_game_events();
    assert_eq!(
        of_event(&posts, GameEvent::FLUID_PICKUP),
        [(
            block_center(pos),
            GameEventContext::of(EntityRef::Player(PLAYER))
        )]
    );
    assert!(of_event(&posts, GameEvent::SHEAR).is_empty());
}

#[test]
fn a_bee_entering_its_hive_posts_block_change() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    let nest = sw("bee_nest", &[("facing", "north"), ("honey_level", "2")]);
    world.set_block_default(pos, nest, UpdateFlags::ALL);
    let bee = world.add_mob("minecraft:bee", Vec3::new(0.5, 64.0, 1.5));
    add_occupant(&mut world, pos, bee);
    assert_eq!(
        of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE),
        [(
            block_center(pos),
            GameEventContext::of_entity_and_state(EntityRef::Stored(bee), nest)
        )]
    );
}

/// The released bee is the source and the state is the one after its honey.
#[test]
fn a_released_bee_posts_block_change_with_the_new_honey() {
    let mut world = listening();
    let pos = p(0, 64, 0);
    hive_with_bee(&mut world, pos, "0", true);
    world.context().environment.day_time = 1000;
    ticker(&mut world, pos);
    let bee = bee_of(&world);
    let grown = world.state(pos);
    assert_ne!(
        grown,
        sw("beehive", &[("facing", "north"), ("honey_level", "0")])
    );
    assert_eq!(
        of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE),
        [(
            block_center(pos),
            GameEventContext::of_entity_and_state(EntityRef::Stored(bee), grown)
        )]
    );

    // At night the bee stays and nothing is posted.
    let mut world = listening();
    hive_with_bee(&mut world, pos, "0", false);
    world.context().environment.day_time = 18_000;
    ticker(&mut world, pos);
    assert!(of_event(&world.take_game_events(), GameEvent::BLOCK_CHANGE).is_empty());
}
