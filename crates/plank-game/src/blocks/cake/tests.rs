//! Cakes and candle cakes (M10 design D30; S15 item 8).

#![allow(clippy::unwrap_used, reason = "test data")]

use plank_types::{BlockPos, GameMode, Vec3};

use super::*;
use crate::blocks::families::state::with_bool;
use crate::blocks::sign::SignEditors;
use crate::interaction::place_context::Placer;
use crate::interaction::use_on::{self, ContainerUse};
use crate::loot::random::LegacyRandom;
use crate::world::Direction;
use crate::world::events::WorldEvent;
use crate::world::memory::MemoryWorld;

const P: BlockPos = BlockPos::new(0, 64, 0);
const ID: i32 = 7;

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(
        ItemId::from_name(&format!("minecraft:{name}")).unwrap(),
        count,
    )
}

fn block(name: &str) -> u16 {
    default_of(&format!("minecraft:{name}")).unwrap()
}

/// Clicks `P` with `stack` in the main hand through the use dispatch, `above` the middle or
/// not; the eater lent as given.
fn click(
    world: &mut MemoryWorld,
    stack: &mut ItemStack,
    above: bool,
    eater: Option<Eater>,
) -> InteractionResult {
    let who = Placer {
        entity_id: ID,
        uuid: 0xAB,
        mode: GameMode::Survival,
        yaw: 0.0,
        pitch: 60.0,
        eyes: Vec3::new(0.5, 66.0, -1.5),
        feet: Vec3::new(0.5, 64.4, -1.5),
        secondary_use: false,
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
        pos: P,
        face: Direction::Up,
        location: Vec3::new(0.5, if above { 64.9 } else { 64.3 }, 0.5),
        inside: false,
    };
    world.context().eater = eater;
    use_on::use_item_on(
        world,
        &mut context,
        Hand::Main,
        stack,
        &ItemStack::EMPTY,
        hit,
    )
    .result
}

fn hungry() -> Eater {
    Eater {
        entity_id: ID,
        can_eat: true,
        slices: 0,
    }
}

/// D30, S15: each empty-hand click eats one slice (`bites` + 1, the slice counted for the
/// application to feed), the seventh removes the cake; a full player eats nothing; a candle
/// on an uneaten cake makes a candle cake; eating a candle cake leaves a cake with one bite
/// and drops the candle; an empty hand on a lit candle puts it out.
#[test]
fn cake_slices_and_candle_drop() {
    let mut world = MemoryWorld::new();
    world.put(P, block("cake"));
    let mut empty = ItemStack::EMPTY;
    assert_eq!(
        click(&mut world, &mut empty, false, None),
        InteractionResult::Pass
    );
    let full = Some(Eater {
        can_eat: false,
        ..hungry()
    });
    assert_eq!(
        click(&mut world, &mut empty, false, full),
        InteractionResult::Pass
    );
    assert_eq!(get_int(world.state(P), "bites"), Some(0));
    for bites in 1..=6 {
        assert_eq!(
            click(&mut world, &mut empty, false, Some(hungry())),
            SUCCESS
        );
        assert_eq!(world.context_ref().eater.unwrap().slices, 1);
        assert_eq!(get_int(world.state(P), "bites"), Some(bites));
    }
    assert_eq!(
        click(&mut world, &mut empty, false, Some(hungry())),
        SUCCESS
    );
    assert_eq!(world.state(P), 0, "the seventh slice removes the cake");

    // A candle on an eaten cake does nothing; on a whole one it makes a candle cake.
    world.put(P, with_int(block("cake"), "bites", 1));
    let mut candle = stack("red_candle", 2);
    click(&mut world, &mut candle, false, None);
    assert_eq!(get_int(world.state(P), "bites"), Some(1));
    world.put(BlockPos::new(0, 65, 0), 0);
    let mut candle = stack("red_candle", 2);
    world.put(P, block("cake"));
    assert_eq!(click(&mut world, &mut candle, false, None), SUCCESS);
    assert_eq!(candle.count(), 1);
    assert_eq!(name(world.state(P)), "minecraft:red_candle_cake");

    // Lit: an empty hand on the candle puts it out.
    world.put(P, with_bool(world.state(P), "lit", true));
    assert_eq!(click(&mut world, &mut empty, true, Some(hungry())), SUCCESS);
    assert!(!get_bool(world.state(P), "lit"));
    assert_eq!(name(world.state(P)), "minecraft:red_candle_cake");

    // Eaten: a cake with one bite and the candle dropped.
    world.context().events.drain();
    assert_eq!(
        click(&mut world, &mut empty, false, Some(hungry())),
        SUCCESS
    );
    assert_eq!(name(world.state(P)), "minecraft:cake");
    assert_eq!(get_int(world.state(P), "bites"), Some(1));
    let drops: Vec<ItemStack> = world
        .context()
        .events
        .drain()
        .filter_map(|event| match event {
            WorldEvent::SpawnItem { stack, .. } => Some(stack),
            _ => None,
        })
        .collect();
    assert_eq!(drops, [stack("red_candle", 1)]);
}

/// The cake's game events and statistics: a candle on a cake posts `block_change` and
/// counts the candle used, every slice posts `eat`, the last slice also `block_destroy`,
/// and putting out a candle cake posts `block_change`.
#[test]
fn cake_posts_its_game_events_and_counts_the_candle() {
    use crate::entity::EntityRef;
    use crate::world::game_event::GameEvent;

    let awards = crate::award::RecordingAwards::default();
    let mut world = MemoryWorld::new();
    world.context().award = Box::new(awards.clone());
    world.put(P, block("cake"));
    world.listen(P, 16);
    let mut candle = stack("red_candle", 2);
    assert_eq!(click(&mut world, &mut candle, false, None), SUCCESS);
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
    assert_eq!(posts[0].context.source, Some(EntityRef::Player(ID)));
    let log = awards.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .any(|line| line == "award:7:Used:minecraft:red_candle:1"),
        "{log:?}"
    );

    // A slice: `eat`.
    let mut empty = ItemStack::EMPTY;
    assert_eq!(
        click(&mut world, &mut empty, false, Some(hungry())),
        SUCCESS
    );
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].event, GameEvent::EAT);

    // The last slice: `eat` then `block_destroy`.
    world.put(P, with_int(block("cake"), "bites", MAX_BITES));
    assert!(world.take_game_events().is_empty());
    assert_eq!(
        click(&mut world, &mut empty, false, Some(hungry())),
        SUCCESS
    );
    let events: Vec<_> = world
        .take_game_events()
        .iter()
        .map(|post| post.event)
        .collect();
    assert_eq!(events, [GameEvent::EAT, GameEvent::BLOCK_DESTROY]);

    // A lit candle cake put out: `block_change`.
    world.put(P, with_bool(block("red_candle_cake"), "lit", true));
    assert_eq!(click(&mut world, &mut empty, true, Some(hungry())), SUCCESS);
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
}
