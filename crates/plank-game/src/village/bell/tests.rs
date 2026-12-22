//! Tests of the bell's block-entity state, resonance and reveal (M11e BL).
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test data")]

use std::sync::Arc;

use plank_data::blocks::default_state;
use plank_types::{BlockPos, Vec3};

use super::{
    BellResonance, DURATION, GLOW_DURATION, MAX_RESONATION_TICKS, SEARCH_RADIUS,
    TICKS_BEFORE_RESONATION, tick, ticker, trigger,
};
use crate::block_entity::LiveState;
use crate::entity::EntityKind;
use crate::entity::ai::brain::memory::MemoryId;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::living::effects::effect_id;
use crate::redstone::bell::{attempt_to_ring, use_without_item};
use crate::redstone::interact::testing::sounds;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Direction};

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn bell_state() -> u16 {
    default_state("minecraft:bell").unwrap()
}

fn place_bell(world: &mut MemoryWorld, pos: BlockPos) {
    world.put(
        BlockPos::new(pos.x, pos.y - 1, pos.z),
        default_state("minecraft:stone").unwrap(),
    );
    world.set_block_default(pos, bell_state(), UpdateFlags::ALL);
    assert!(world.block_entity(pos).is_some());
}

/// The live bell state at `pos`.
fn bell_at(world: &MemoryWorld, pos: BlockPos) -> &BellResonance {
    match &world
        .context_ref()
        .block_entities
        .get(pos)
        .expect("the bell is live")
        .state
    {
        LiveState::Bell(bell) => bell,
        other => panic!("not a bell: {other:?}"),
    }
}

/// Rings the bell the way the ring block event does: `onHit` then `triggerEvent`.
fn ring(world: &mut MemoryWorld, pos: BlockPos) {
    super::on_hit(world, pos, Direction::North);
    trigger(world, pos, Direction::North);
}

/// One ticker pass for the bell at `pos`.
fn one_tick(world: &mut MemoryWorld, pos: BlockPos) {
    ticker(world, pos);
}

/// Gives the mob `id` a fresh empty brain, with the heard-bell memory registered or not.
fn install_brain(world: &mut MemoryWorld, id: i32, register_heard_bell: bool) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        panic!("no entity {id}");
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    let ai = mob
        .ai
        .get_or_insert_with(|| Box::new(crate::entity::ai::MobAi::default()));
    ai.brain = Some(Box::new(crate::entity::ai::brain::Brain::default()));
    if register_heard_bell {
        ai.brain
            .as_deref_mut()
            .unwrap()
            .memories
            .register(MemoryId::HeardBellTime);
    }
}

fn heard_bell(world: &MemoryWorld, id: i32) -> Option<i64> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    mob.ai
        .as_deref()?
        .brain
        .as_deref()?
        .memories
        .long(MemoryId::HeardBellTime)
}

fn glowing_duration(world: &MemoryWorld, id: i32) -> Option<i32> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    mob.living
        .effects
        .get(effect_id("minecraft:glowing"))
        .map(|effect| effect.duration)
}

#[test]
fn m11e_bl_shake_lasts_fifty_ticks() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    ring(&mut world, pos);
    assert!(bell_at(&world, pos).shaking);
    assert_eq!(bell_at(&world, pos).ticks, 0);
    for _ in 0..49 {
        one_tick(&mut world, pos);
    }
    assert!(bell_at(&world, pos).shaking);
    assert_eq!(bell_at(&world, pos).ticks, 49);
    one_tick(&mut world, pos);
    assert!(!bell_at(&world, pos).shaking);
    assert_eq!(bell_at(&world, pos).ticks, 0);
}

#[test]
fn m11e_bl_repeated_hit_restarts_the_shake() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    ring(&mut world, pos);
    for _ in 0..10 {
        one_tick(&mut world, pos);
    }
    assert_eq!(bell_at(&world, pos).ticks, 10);
    ring(&mut world, pos);
    let bell = bell_at(&world, pos);
    assert!(bell.shaking);
    assert_eq!((bell.ticks, bell.resonation_ticks), (0, 0));
}

#[test]
fn m11e_bl_no_raider_no_resonance() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    world.add_mob("minecraft:villager", Vec3::new(2.5, 64.0, 0.5));
    ring(&mut world, pos);
    for _ in 0..60 {
        one_tick(&mut world, pos);
    }
    assert!(!bell_at(&world, pos).resonating);
    let names: Vec<String> = sounds(&world).into_iter().map(|h| h.name).collect();
    assert!(
        !names
            .iter()
            .any(|name| name == "minecraft:block.bell.resonate")
    );
}

#[test]
fn m11e_bl_raider_resonance_glows_for_sixty_ticks() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    let pillager = world.add_mob("minecraft:pillager", Vec3::new(2.5, 64.0, 0.5));
    ring(&mut world, pos);
    // The source starts resonating at tick 5 and reveals 40 resonation ticks later.
    for _ in 0..TICKS_BEFORE_RESONATION {
        one_tick(&mut world, pos);
    }
    assert!(bell_at(&world, pos).resonating);
    assert_eq!(bell_at(&world, pos).resonation_ticks, 1);
    assert!(
        sounds(&world)
            .iter()
            .any(|h| h.name == "minecraft:block.bell.resonate")
    );
    for _ in 0..MAX_RESONATION_TICKS {
        one_tick(&mut world, pos);
    }
    assert!(!bell_at(&world, pos).resonating);
    assert_eq!(glowing_duration(&world, pillager), Some(GLOW_DURATION));
}

#[test]
fn m11e_bl_reveal_is_bounded_to_the_search_radius() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    let near = world.add_mob("minecraft:pillager", Vec3::new(20.5, 64.0, 0.5));
    let far = world.add_mob("minecraft:pillager", Vec3::new(40.5, 64.0, 0.5));
    let outside = world.add_mob(
        "minecraft:pillager",
        Vec3::new(f64::from(SEARCH_RADIUS) + 5.5, 64.0, 0.5),
    );
    ring(&mut world, pos);
    for _ in 0..TICKS_BEFORE_RESONATION + MAX_RESONATION_TICKS {
        one_tick(&mut world, pos);
    }
    // The 40-block raider is in the cached 48-block list but too far to start resonance; the
    // 20-block one starts it, and the reveal covers every raider within 48.
    assert_eq!(glowing_duration(&world, near), Some(GLOW_DURATION));
    assert_eq!(glowing_duration(&world, far), Some(GLOW_DURATION));
    assert_eq!(glowing_duration(&world, outside), None);
}

#[test]
fn m11e_bl_villagers_hear_within_thirty_two() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    let hearing = world.add_mob("minecraft:villager", Vec3::new(20.5, 64.0, 0.5));
    let deaf = world.add_mob("minecraft:villager", Vec3::new(40.5, 64.0, 0.5));
    let outside = world.add_mob(
        "minecraft:villager",
        Vec3::new(f64::from(SEARCH_RADIUS) + 5.5, 64.0, 0.5),
    );
    let unregistered = world.add_mob("minecraft:villager", Vec3::new(5.5, 64.0, 0.5));
    for id in [hearing, deaf, outside] {
        install_brain(&mut world, id, true);
    }
    install_brain(&mut world, unregistered, false);
    world.set_game_time(40);
    ring(&mut world, pos);
    assert_eq!(heard_bell(&world, hearing), Some(40));
    assert_eq!(
        heard_bell(&world, deaf),
        None,
        "32 blocks is the memory range"
    );
    assert_eq!(heard_bell(&world, outside), None, "outside the search box");
    assert_eq!(
        heard_bell(&world, unregistered),
        None,
        "an unregistered memory ignores the set"
    );
}

#[test]
fn m11e_bl_search_is_cached_between_rings() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    ring(&mut world, pos);
    // A villager arriving within 60 ticks is not in the cached list; the search runs again
    // only once the game time is past the cached one plus 60.
    let late = world.add_mob("minecraft:villager", Vec3::new(5.5, 64.0, 0.5));
    install_brain(&mut world, late, true);
    world.set_game_time(20);
    ring(&mut world, pos);
    assert_eq!(heard_bell(&world, late), None);
    world.set_game_time(60);
    ring(&mut world, pos);
    assert_eq!(heard_bell(&world, late), None, "the cache lasts 60 ticks");
    world.set_game_time(61);
    ring(&mut world, pos);
    assert!(heard_bell(&world, late).is_some());
}

#[test]
fn m11e_bl_resonate_hook_replaces_the_revealed_entities() {
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    let pillager = world.add_mob("minecraft:pillager", Vec3::new(2.5, 64.0, 0.5));
    let villager = world.add_mob("minecraft:villager", Vec3::new(4.5, 64.0, 0.5));
    ring(&mut world, pos);
    // A plugin replaces the raider list with the villager: only it glows afterwards.
    hooks.answer(HookId::BellResonate, Answer::Entities(vec![villager]));
    for _ in 0..TICKS_BEFORE_RESONATION + MAX_RESONATION_TICKS {
        one_tick(&mut world, pos);
    }
    let calls = hooks.calls_of(HookId::BellResonate);
    assert_eq!(calls.len(), 1);
    assert_eq!(glowing_duration(&world, villager), Some(GLOW_DURATION));
    assert_eq!(glowing_duration(&world, pillager), None);
}

#[test]
fn m11e_bl_ring_block_event_drives_the_ticker() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    // A player's click queues the ring block event; the next tick runs it before the ticker.
    let state = world.state(pos);
    let hit = crate::interaction::place_context::Hit {
        pos,
        face: Direction::South,
        location: Vec3::new(0.5, 64.5, 1.0),
        inside: false,
    };
    let placer = crate::redstone::interact::testing::placer();
    assert!(matches!(
        use_without_item(&mut world, &placer, state, &hit),
        crate::interaction::use_on::InteractionResult::Success(_)
    ));
    assert_eq!(world.context_ref().block_events.len(), 1);
    world.step(1);
    assert!(bell_at(&world, pos).shaking);
    assert_eq!(bell_at(&world, pos).ticks, 1);
    world.step(49);
    assert!(!bell_at(&world, pos).shaking);
    assert_eq!(bell_at(&world, pos).ticks, 0);
}

#[test]
fn m11e_bl_chunk_unload_drops_the_ringing_state() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    place_bell(&mut world, pos);
    ring(&mut world, pos);
    world.unload(pos.chunk());
    assert!(world.context_ref().block_entities.get(pos).is_none());
    assert!(world.context_ref().tickers.get(pos).is_none());
}

#[test]
fn m11e_bl_attempt_to_ring_without_a_bell_entity_does_nothing() {
    let mut world = MemoryWorld::new();
    let pos = p(0, 64, 0);
    world.put(pos, bell_state());
    assert!(!attempt_to_ring(&mut world, pos, None, None));
    assert!(world.context_ref().block_events.is_empty());
}

/// The seam's step still advances an independent state (kept for callers holding one).
#[test]
fn m11e_bl_tick_advances_an_independent_state() {
    let mut world = MemoryWorld::new();
    let mut bell = BellResonance {
        ticks: 7,
        shaking: true,
        ..BellResonance::default()
    };
    assert!(!tick(&mut world, p(0, 64, 0), &mut bell));
    assert_eq!(bell.ticks, 8);
}

/// The shake ending clears the cached list only when no resonance is running; the reveal at
/// the resonance limit clears it (and the resonating flag) after the glow step.
#[test]
fn m11e_bl_shake_end_keeps_the_list_while_resonating() {
    let mut world = MemoryWorld::new();
    let mut bell = BellResonance {
        ticks: DURATION - 1,
        shaking: true,
        resonating: true,
        nearby: Some(vec![7]),
        ..BellResonance::default()
    };
    assert!(!tick(&mut world, p(0, 64, 0), &mut bell));
    assert!(!bell.shaking);
    assert_eq!(bell.ticks, 0);
    assert_eq!(
        bell.nearby.as_deref(),
        Some([7].as_slice()),
        "the shake end keeps the list while a resonance runs"
    );
    assert_eq!(bell.resonation_ticks, 1);
    bell.resonation_ticks = MAX_RESONATION_TICKS;
    assert!(
        tick(&mut world, p(0, 64, 0), &mut bell),
        "the resonance just ended"
    );
    assert!(!bell.resonating);
    assert_eq!(
        bell.nearby.as_deref(),
        Some([].as_slice()),
        "the reveal clears the list"
    );
}
