//! FI's pufferfish tests: the puff timers with their hook, the scare goal, the stings.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::ai::test_support::Harness;
use crate::entity::players::NoPlayers;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, Call, RecordingHooks};
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const PLAYER: i32 = 900;

fn puff(world: &MemoryWorld, id: i32) -> crate::entity::mob::species::PufferfishData {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => match mob.species {
            Species::Pufferfish(data) => data,
            _ => unreachable!(),
        },
        _ => unreachable!(),
    }
}

fn set_puff(
    world: &mut MemoryWorld,
    id: i32,
    f: impl FnOnce(&mut crate::entity::mob::species::PufferfishData),
) {
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind
        && let Species::Pufferfish(data) = &mut mob.species
    {
        f(data);
    }
}

fn tick(world: &mut MemoryWorld, id: i32) {
    pre_tick(&mut MobCtx {
        world,
        players: &mut NoPlayers,
        id,
    });
}

/// Inflating: small to mid at once, mid to full past 40; deflating: full to mid past 60, mid
/// to small past 100. Each change asks the hook, plays its sound and sets the box.
#[test]
fn puffs_up_and_down() {
    let mut world = MemoryWorld::new();
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    let id = world.add_mob("minecraft:pufferfish", Vec3::new(0.5, 0.0, 0.5));
    let info =
        crate::entity::types::info(world.context_ref().entities.get(id).unwrap().base.type_id)
            .unwrap();
    set_puff(&mut world, id, |p| p.inflate_counter = 1);
    tick(&mut world, id);
    assert_eq!(
        (
            puff(&world, id).puff_state,
            puff(&world, id).inflate_counter
        ),
        (1, 2)
    );
    assert_eq!(
        world.context_ref().entities.get(id).unwrap().base.width,
        info.width * 0.7
    );
    for _ in 0..39 {
        tick(&mut world, id);
    }
    assert_eq!(puff(&world, id).puff_state, 1, "counter 41 not yet seen");
    tick(&mut world, id);
    assert_eq!(puff(&world, id).puff_state, 2);
    assert_eq!(
        world.context_ref().entities.get(id).unwrap().base.width,
        info.width
    );
    let states: Vec<i32> = hooks
        .calls()
        .iter()
        .filter_map(|call| match call {
            Call::PufferFishStateChange(_, event) => Some(event.new_state),
            _ => None,
        })
        .collect();
    assert_eq!(states, [1, 2]);

    // Deflating.
    set_puff(&mut world, id, |p| p.inflate_counter = 0);
    for _ in 0..61 {
        tick(&mut world, id);
    }
    assert_eq!(puff(&world, id).puff_state, 2);
    tick(&mut world, id);
    assert_eq!(puff(&world, id).puff_state, 1);
    // A cancel keeps the state and holds the timer.
    hooks.answer(HookId::PufferFishStateChange, Answer::Cancel);
    set_puff(&mut world, id, |p| p.deflate_timer = 101);
    tick(&mut world, id);
    assert_eq!(
        (puff(&world, id).puff_state, puff(&world, id).deflate_timer),
        (1, 101)
    );
    hooks.allow(HookId::PufferFishStateChange);
    tick(&mut world, id);
    assert_eq!(puff(&world, id).puff_state, 0);
    // `NoAI` stops the timers.
    set_puff(&mut world, id, |p| p.inflate_counter = 1);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.mob.no_ai = true;
    }
    tick(&mut world, id);
    assert_eq!(puff(&world, id).puff_state, 0);
}

/// The puff goal: a survival player within 2 blocks scares; a creative player, another
/// pufferfish (not scary) and the fish itself do not. Start and stop set the counter.
#[test]
fn scare_goal() {
    let mut h = Harness::new("minecraft:pufferfish", Vec3::new(0.5, 0.0, 0.5));
    assert!(!h.run(PuffGoal::can_use));
    h.world
        .add_mob("minecraft:pufferfish", Vec3::new(1.5, 0.0, 0.5));
    assert!(!h.run(PuffGoal::can_use));
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(2.0, 0.0, 0.5));
    facts.game_mode = plank_types::GameMode::Creative;
    h.world.add_player(facts);
    assert!(!h.run(PuffGoal::can_use));
    facts.game_mode = plank_types::GameMode::Survival;
    h.world.add_player(facts);
    assert!(h.run(PuffGoal::can_use));
    h.run(PuffGoal::start);
    assert_eq!(puff(&h.world, h.id).inflate_counter, 1);
    h.run(PuffGoal::stop);
    assert_eq!(puff(&h.world, h.id).inflate_counter, 0);
}

/// A puffed fish stings a touching mob: `1 + state` damage, poison for `60 × state`, the sting
/// sound; a small fish stings nothing.
#[test]
fn stings_touching_mobs() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, -1, 0), 0);
    let fish = world.add_mob("minecraft:pufferfish", Vec3::new(0.5, 0.0, 0.5));
    let victim = world.add_mob("minecraft:cow", Vec3::new(1.0, 0.0, 0.5));
    // The undead refuse poison (`ignores_poison_and_regen`): the zombie is hurt, not poisoned.
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(0.0, 0.0, 0.5));
    let health = |world: &MemoryWorld| match &world.context_ref().entities.get(victim).unwrap().kind
    {
        EntityKind::Mob(mob) => mob.living.health,
        _ => unreachable!(),
    };
    let before = health(&world);
    let zombie_health =
        |world: &MemoryWorld| match &world.context_ref().entities.get(zombie).unwrap().kind {
            EntityKind::Mob(mob) => mob.living.health,
            _ => unreachable!(),
        };
    let zombie_before = zombie_health(&world);
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut NoPlayers,
        id: fish,
    };
    ai_step(&mut cx);
    assert_eq!(health(&world), before, "a small fish");
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut NoPlayers,
        id: fish,
    };
    set_puff_state(&mut cx, 2);
    ai_step(&mut cx);
    assert!(health(&world) < before);
    assert!(zombie_health(&world) < zombie_before, "the zombie is hurt");
    let poison = plank_data::effects::mob_effect_id("minecraft:poison").unwrap();
    match &world.context_ref().entities.get(victim).unwrap().kind {
        EntityKind::Mob(mob) => assert!(mob.living.effects.has(u32::from(poison))),
        _ => unreachable!(),
    }
    match &world.context_ref().entities.get(zombie).unwrap().kind {
        EntityKind::Mob(mob) => assert!(!mob.living.effects.has(u32::from(poison))),
        _ => unreachable!(),
    }
    let sting = sound_id("minecraft:entity.puffer_fish.sting").unwrap();
    assert!(
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|e| matches!(
                e,
                EntityEvent::Sound { sound, .. } if *sound == sting
            ))
    );
}

/// A player touching a puffed fish is hurt and poisoned, with game event 9; not by a small
/// fish, and no game event from a silent one.
#[test]
fn stings_a_touching_player() {
    let mut world = MemoryWorld::new();
    let fish = world.add_mob("minecraft:pufferfish", Vec3::new(0.5, 0.0, 0.5));
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(1.0, 0.0, 0.5)));
    let mut ports = std::mem::take(world.memory_players_mut());
    assert!(!player_touch(&mut world, &mut ports, fish, PLAYER));
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut NoPlayers,
        id: fish,
    };
    set_puff_state(&mut cx, 1);
    assert!(player_touch(&mut world, &mut ports, fish, PLAYER));
    let player = ports.get(PLAYER).unwrap();
    assert!(player.state.health < 20.0);
    let poison = plank_data::effects::mob_effect_id("minecraft:poison").unwrap();
    assert!(player.state.effects.has(u32::from(poison)));
    assert!(
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|e| matches!(
                e,
                EntityEvent::GameEventTo {
                    player: PLAYER,
                    event: STING_GAME_EVENT,
                    ..
                }
            ))
    );
}
