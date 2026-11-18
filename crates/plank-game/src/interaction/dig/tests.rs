use plank_data::blocks::default_state;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::*;
use crate::interaction::destroy_speed::DigConditions;
use crate::interaction::rules::{DEFAULT_BLOCK_INTERACTION_RANGE, SpawnProtection};
use crate::loot::drops::DropRandom;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;
use crate::world::memory::MemoryWorld;

const ID: i32 = 7;
const POS: BlockPos = BlockPos::new(0, 64, 2);
const START: i32 = 1000;

fn state(name: &str) -> u16 {
    default_state(name).unwrap()
}

fn stack(name: &str) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn digger(mode: GameMode, main_hand: &ItemStack) -> Digger<'_> {
    let feet = Vec3::new(0.5, 64.0, 0.5);
    Digger {
        entity_id: ID,
        mode,
        main_hand,
        conditions: DigConditions::default(),
        op_level: 0,
        spawn_protection: SpawnProtection {
            spawn: BlockPos::new(0, 64, 0),
            radius: 0,
            any_ops: false,
            is_op: false,
            in_spawn_dimension: true,
        },
        feet,
        eyes: Vec3::new(feet.x, feet.y + 1.62, feet.z),
        interaction_range: DEFAULT_BLOCK_INTERACTION_RANGE,
        block_drops: true,
    }
}

fn world_with(block: &str) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.put(POS, state(block));
    world
}

fn events(world: &mut MemoryWorld) -> Vec<WorldEvent> {
    world.context().events.drain().collect()
}

fn destructions(events: &[WorldEvent]) -> Vec<i32> {
    events
        .iter()
        .filter_map(|e| match e {
            WorldEvent::BlockDestruction {
                breaker, progress, ..
            } => {
                assert_eq!(*breaker, ID);
                Some(*progress)
            }
            _ => None,
        })
        .collect()
}

fn level_events(events: &[WorldEvent]) -> Vec<(i32, Option<i32>)> {
    events
        .iter()
        .filter_map(|e| match e {
            WorldEvent::LevelEvent { event, except, .. } => Some((*event, *except)),
            _ => None,
        })
        .collect()
}

fn spawned(events: &[WorldEvent]) -> Vec<(&'static str, i32)> {
    events
        .iter()
        .filter_map(|e| match e {
            WorldEvent::SpawnItem { stack, .. } => Some((stack.item().name(), stack.count())),
            _ => None,
        })
        .collect()
}

struct Session {
    world: MemoryWorld,
    random: DropRandom,
    dig: DigState,
}

impl Session {
    fn new(block: &str) -> Self {
        Self {
            world: world_with(block),
            random: DropRandom::new(1, 1),
            dig: DigState::new(START),
        }
    }

    fn act(&mut self, digger: &Digger<'_>, action: DigAction) -> DigOutcome {
        self.dig
            .handle(&mut self.world, &mut self.random, digger, action, POS, 2)
    }

    fn tick(&mut self, digger: &Digger<'_>, now: i32) -> DigOutcome {
        self.dig
            .tick(&mut self.world, &mut self.random, digger, now)
    }

    fn block(&self) -> u16 {
        self.world.state(POS)
    }
}

#[test]
fn creative_start_breaks_at_once_without_drops() {
    let mut s = Session::new("minecraft:stone");
    let hand = ItemStack::EMPTY;
    let out = s.act(&digger(GameMode::Creative, &hand), DigAction::Start);
    assert!(out.broke);
    assert!(out.replies.is_empty());
    assert_eq!(s.block(), 0);
    let events = events(&mut s.world);
    // 2001 to everyone but the breaker; no drops in creative.
    assert_eq!(level_events(&events), [(2001, Some(ID))]);
    assert!(spawned(&events).is_empty());
}

#[test]
fn creative_sword_is_refused_with_a_resync() {
    let mut s = Session::new("minecraft:stone");
    let sword = stack("minecraft:diamond_sword");
    let out = s.act(&digger(GameMode::Creative, &sword), DigAction::Start);
    assert_eq!(out.replies, [DigReply::BlockUpdate(POS)]);
    assert!(!out.broke);
    assert_eq!(s.block(), state("minecraft:stone"));
}

#[test]
fn adventure_and_spectator_are_refused_with_a_resync() {
    for mode in [GameMode::Adventure, GameMode::Spectator] {
        let mut s = Session::new("minecraft:stone");
        let pick = stack("minecraft:diamond_pickaxe");
        let out = s.act(&digger(mode, &pick), DigAction::Start);
        assert_eq!(out.replies, [DigReply::BlockUpdate(POS)], "{mode:?}");
        assert!(!s.dig.is_destroying());
    }
}

#[test]
fn spawn_protection_sends_only_the_overlay() {
    let mut s = Session::new("minecraft:stone");
    let hand = ItemStack::EMPTY;
    let mut d = digger(GameMode::Survival, &hand);
    d.spawn_protection.radius = 16;
    d.spawn_protection.any_ops = true;
    let out = s.act(&d, DigAction::Start);
    assert_eq!(out.replies, [DigReply::SpawnProtection(POS)]);
    assert!(events(&mut s.world).is_empty());
    // Ops are exempt.
    d.spawn_protection.is_op = true;
    let out = s.act(&d, DigAction::Start);
    assert!(out.replies.is_empty());
    assert!(s.dig.is_destroying());
}

#[test]
fn out_of_reach_and_unloaded_blocks_are_ignored() {
    let mut s = Session::new("minecraft:stone");
    let hand = ItemStack::EMPTY;
    let mut d = digger(GameMode::Creative, &hand);
    d.eyes = Vec3::new(0.5, 65.62, 10.0);
    let out = s.act(&d, DigAction::Start);
    assert_eq!(out, DigOutcome::default());
    assert_eq!(s.block(), state("minecraft:stone"));
    s.world.unload(POS.chunk());
    let out = s.act(&digger(GameMode::Creative, &hand), DigAction::Start);
    assert_eq!(out, DigOutcome::default());
}

#[test]
fn survival_insta_mine_breaks_on_start_and_drops() {
    let mut s = Session::new("minecraft:torch");
    let hand = ItemStack::EMPTY;
    let out = s.act(&digger(GameMode::Survival, &hand), DigAction::Start);
    assert!(out.broke);
    assert_eq!(out.tool_damage, 0);
    let events = events(&mut s.world);
    assert_eq!(level_events(&events), [(2001, Some(ID))]);
    assert_eq!(spawned(&events), [("minecraft:torch", 1)]);
    assert!(!s.dig.is_destroying());
}

#[test]
fn stop_is_judged_by_wall_clock_from_0_7() {
    // Stone by hand: 1/150 per tick; STOP needs (ticks + 1) / 150 ≥ 0.7, i.e. 104 ticks.
    let hand = ItemStack::EMPTY;
    let d = digger(GameMode::Survival, &hand);

    let mut s = Session::new("minecraft:stone");
    let out = s.act(&d, DigAction::Start);
    assert!(out.replies.is_empty());
    assert_eq!(destructions(&events(&mut s.world)), [0]);
    // The server ran one slow tick: the clock jumped 103 ticks (progress 0.693).
    s.tick(&d, START + 103);
    let out = s.act(&d, DigAction::Stop);
    assert!(!out.broke);
    assert!(s.dig.has_delayed_destroy());
    assert_eq!(s.block(), state("minecraft:stone"));

    let mut s = Session::new("minecraft:stone");
    s.act(&d, DigAction::Start);
    s.tick(&d, START + 104);
    events(&mut s.world);
    let out = s.act(&d, DigAction::Stop);
    assert!(out.broke);
    assert!(out.replies.is_empty());
    assert_eq!(s.block(), 0);
    let events = events(&mut s.world);
    // The overlay is cleared, then the break effects; stone by hand drops nothing.
    assert_eq!(destructions(&events), [-1]);
    assert_eq!(level_events(&events), [(2001, Some(ID))]);
    assert!(spawned(&events).is_empty());
}

#[test]
fn delayed_destroy_uses_elapsed_time() {
    let hand = ItemStack::EMPTY;
    let d = digger(GameMode::Survival, &hand);
    let mut s = Session::new("minecraft:stone");
    s.act(&d, DigAction::Start);
    s.tick(&d, START + 60);
    let out = s.act(&d, DigAction::Stop);
    assert!(!out.broke);
    assert!(s.dig.has_delayed_destroy());
    // Vanilla passes the start tick (1000) as the elapsed time and would break the block on
    // the next tick; Paper measures now − start.
    s.tick(&d, START + 61);
    assert_eq!(s.block(), state("minecraft:stone"));
    for now in START + 62..START + 149 {
        let out = s.tick(&d, now);
        assert!(!out.broke, "broke at {now}");
    }
    events(&mut s.world);
    // 149 ticks after START: progress (149 + 1) / 150 = 1.
    let out = s.tick(&d, START + 149);
    assert!(out.broke);
    assert!(
        out.replies.is_empty(),
        "a delayed destroy is not acknowledged"
    );
    assert!(!s.dig.has_delayed_destroy());
    assert_eq!(s.block(), 0);
    let events = events(&mut s.world);
    assert_eq!(destructions(&events), [10]);
    assert_eq!(level_events(&events), [(2001, Some(ID))]);
}

#[test]
fn digging_ticks_send_particles_and_crack_stages() {
    let hand = ItemStack::EMPTY;
    let d = digger(GameMode::Survival, &hand);
    let mut s = Session::new("minecraft:stone");
    s.act(&d, DigAction::Start);
    events(&mut s.world);
    let mut kinds = Vec::new();
    let mut stages = Vec::new();
    for now in START + 1..=START + 20 {
        s.tick(&d, now);
        let events = events(&mut s.world);
        for (event, except) in level_events(&events) {
            // Progress particles go to everyone, the digger included.
            assert_eq!(except, None);
            kinds.push(event);
        }
        stages.extend(destructions(&events));
    }
    // Every fourth tick spent (4, 8, ...) has the sound.
    let expected: Vec<i32> = (1..=20)
        .map(|t| if t % 4 == 0 { 2020 } else { 2019 })
        .collect();
    assert_eq!(kinds, expected);
    // Stage 1 once (ticks + 1) / 150 ≥ 0.1: at 14 ticks spent.
    assert_eq!(stages, [1]);
}

#[test]
fn abort_clears_the_overlay() {
    let hand = ItemStack::EMPTY;
    let d = digger(GameMode::Survival, &hand);
    let mut s = Session::new("minecraft:stone");
    s.act(&d, DigAction::Start);
    events(&mut s.world);
    s.act(&d, DigAction::Abort);
    assert!(!s.dig.is_destroying());
    assert_eq!(destructions(&events(&mut s.world)), [-1]);
    // A second START on another block while digging resyncs the old one.
    s.act(&d, DigAction::Start);
    let other = BlockPos::new(1, 64, 2);
    s.world.put(other, state("minecraft:stone"));
    let out = s
        .dig
        .handle(&mut s.world, &mut s.random, &d, DigAction::Start, other, 1);
    assert_eq!(out.replies, [DigReply::BlockUpdate(POS)]);
    assert_eq!(s.dig.destroy_pos(), other);
}

#[test]
fn correct_tool_drops_and_wears() {
    let pick = stack("minecraft:diamond_pickaxe");
    let d = digger(GameMode::Survival, &pick);
    let mut s = Session::new("minecraft:stone");
    s.act(&d, DigAction::Start);
    // 8 / 1.5 / 30 per tick: 6 ticks to 1.0 (the client sends STOP then).
    s.tick(&d, START + 5);
    events(&mut s.world);
    let out = s.act(&d, DigAction::Stop);
    assert!(out.broke);
    assert_eq!(out.tool_damage, 1);
    assert_eq!(
        spawned(&events(&mut s.world)),
        [("minecraft:cobblestone", 1)]
    );
}

#[test]
fn game_master_blocks_need_creative_op_level_2() {
    let hand = ItemStack::EMPTY;
    let mut s = Session::new("minecraft:command_block");
    let mut d = digger(GameMode::Creative, &hand);
    let out = s.act(&d, DigAction::Start);
    assert_eq!(out.replies, [DigReply::BlockUpdate(POS)]);
    assert_eq!(s.world.changed(), [POS]);
    d.op_level = 2;
    let out = s.act(&d, DigAction::Start);
    assert!(out.broke);
}

#[test]
fn ice_melts_over_water_unless_silk_touch() {
    let pick = stack("minecraft:iron_pickaxe");
    let d = digger(GameMode::Survival, &pick);
    let mut s = Session::new("minecraft:ice");
    s.world.put(
        BlockPos::new(POS.x, POS.y - 1, POS.z),
        state("minecraft:water"),
    );
    s.act(&d, DigAction::Start);
    s.tick(&d, START + 30);
    let out = s.act(&d, DigAction::Stop);
    assert!(out.broke);
    assert_eq!(s.block(), state("minecraft:water"));
}
