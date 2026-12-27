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
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn digger(mode: GameMode, main_hand: &ItemStack) -> Digger<'_> {
    let feet = Vec3::new(0.5, 64.0, 0.5);
    Digger {
        entity_id: ID,
        uuid: 0x1234,
        mode,
        main_hand,
        secondary_use: false,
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
            random: DropRandom::new(1),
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

/// `Block.playerDestroy` in both versions: breaking a block with the correct tool in
/// survival costs 0.005 food exhaustion; creative breaks and wrong-tool breaks cost
/// nothing (they never reach `playerDestroy`).
#[test]
fn breaking_with_the_correct_tool_costs_exhaustion() {
    // Survival, correct tool (the hand on a torch): 0.005.
    let mut s = Session::new("minecraft:torch");
    let hand = ItemStack::EMPTY;
    let out = s.act(&digger(GameMode::Survival, &hand), DigAction::Start);
    assert!(out.broke);
    assert_eq!(out.exhaustion, 0.005);
    // Creative: nothing.
    let mut s = Session::new("minecraft:stone");
    let out = s.act(&digger(GameMode::Creative, &hand), DigAction::Start);
    assert!(out.broke);
    assert_eq!(out.exhaustion, 0.0);
    // Survival, wrong tool (the hand on stone breaks it on STOP at 0.7): no exhaustion.
    let mut s = Session::new("minecraft:stone");
    let d = digger(GameMode::Survival, &hand);
    let _ = s.act(&d, DigAction::Start);
    s.tick(&d, START + 104);
    let out = s.act(&d, DigAction::Stop);
    assert!(out.broke, "the stone breaks by hand on STOP");
    assert_eq!(out.exhaustion, 0.0);
}

/// `DecoratedPotBlock.playerWillDestroy`: a main-hand tool of `#breaks_decorated_pots`
/// cracks the pot before it breaks, so its loot table drops the sherds; a bare hand, or
/// silk touch, keeps the pot intact.
#[test]
fn a_tool_shatters_a_decorated_pot() {
    use plank_nbt::{Compound, Tag};

    fn pot_session() -> Session {
        let mut world = world_with("minecraft:decorated_pot");
        let kind =
            plank_items::registry::id_of("minecraft:block_entity_type", "minecraft:decorated_pot")
                .unwrap();
        let mut entity = plank_world::BlockEntity::new_at(kind, POS.x, POS.y, POS.z).unwrap();
        entity.nbt.insert(
            "sherds",
            Tag::Compound(
                Compound::new()
                    .with("front", "minecraft:brick")
                    .with("left", "minecraft:angler_pottery_sherd"),
            ),
        );
        world.put_block_entity(POS, entity);
        Session {
            world,
            random: DropRandom::new(1),
            dig: DigState::new(START),
        }
    }

    fn drops(hand: &ItemStack) -> Vec<(&'static str, i32)> {
        let mut s = pot_session();
        let out = s.act(&digger(GameMode::Survival, hand), DigAction::Start);
        assert!(out.broke, "the pot has no hardness");
        spawned(&events(&mut s.world))
    }

    // The pickaxe is in the tag: left, then front (the dynamic drop's order).
    let pickaxe = stack("minecraft:diamond_pickaxe");
    assert_eq!(
        drops(&pickaxe),
        [
            ("minecraft:angler_pottery_sherd", 1),
            ("minecraft:brick", 1)
        ]
    );
    // A bare hand is not in the tag: the intact pot drops.
    assert_eq!(drops(&ItemStack::EMPTY), [("minecraft:decorated_pot", 1)]);
    // Silk touch prevents the shattering.
    let mut silk = stack("minecraft:diamond_pickaxe");
    {
        use std::collections::BTreeMap;
        use std::sync::Arc;
        let levels = BTreeMap::from([(
            plank_items::registry::Ref::from_name("minecraft:silk_touch").unwrap(),
            1,
        )]);
        silk.set(
            plank_items::ComponentType::ENCHANTMENTS,
            plank_items::ComponentValue::Enchantments(Arc::new(
                plank_items::components::records::Enchantments { levels },
            )),
        );
    }
    assert_eq!(drops(&silk), [("minecraft:decorated_pot", 1)]);
}

/// A silk-touch pickaxe breaking a full bee nest fires `bee_nest_destroyed` with the
/// tool and the occupant count from before the break.
#[test]
fn breaking_a_full_bee_nest_awards_its_trigger() {
    let mut s = Session::new("minecraft:bee_nest");
    let awards = crate::award::RecordingAwards::default();
    s.world.context().award = Box::new(awards.clone());
    s.world.put(POS, 0);
    s.world.set_block_default(
        POS,
        state("minecraft:bee_nest"),
        crate::world::flags::UpdateFlags::ALL,
    );
    crate::block_entity::ensure(&mut s.world, POS);
    {
        let live = s.world.context().block_entities.get_mut(POS).unwrap();
        let crate::block_entity::LiveState::Beehive(hive) = &mut live.state else {
            panic!("a beehive live state");
        };
        hive.stored = (0..3)
            .map(|_| crate::block_entity::beehive::Occupant {
                entity_data: plank_nbt::Compound::new(),
                ticks_in_hive: 0,
                min_ticks_in_hive: 0,
                exit_tick_counter: 0,
            })
            .collect();
    }
    let mut pickaxe = stack("minecraft:diamond_pickaxe");
    {
        use std::collections::BTreeMap;
        use std::sync::Arc;
        let levels = BTreeMap::from([(
            plank_items::registry::Ref::from_name("minecraft:silk_touch").unwrap(),
            1,
        )]);
        pickaxe.set(
            plank_items::ComponentType::ENCHANTMENTS,
            plank_items::ComponentValue::Enchantments(Arc::new(
                plank_items::components::records::Enchantments { levels },
            )),
        );
    }
    let d = digger(GameMode::Survival, &pickaxe);
    s.act(&d, DigAction::Start);
    s.tick(&d, START + 100);
    let out = s.act(&d, DigAction::Stop);
    assert!(out.broke);
    assert_eq!(s.block(), 0, "the nest broke");
    let recorded = awards.facts.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let (player, trigger, facts) = &recorded[0];
    assert_eq!((*player, *trigger), (ID, "minecraft:bee_nest_destroyed"));
    assert_eq!(facts.num_bees, Some(3));
    assert_eq!(
        facts.item.as_ref().unwrap().item().name(),
        "minecraft:diamond_pickaxe"
    );
    assert_eq!(facts.block_state, Some(state("minecraft:bee_nest")));
}

/// A survival break of an unopened shulker box unpacks its loot table with the player
/// (rolled contents in the dropped box) and clears the pending table from the box.
#[test]
fn a_survival_break_unpacks_a_shulker_box_and_clears_its_table() {
    let mut s = Session::new("minecraft:shulker_box");
    s.world.put(POS, 0);
    s.world.set_block_default(
        POS,
        state("minecraft:shulker_box"),
        crate::world::flags::UpdateFlags::ALL,
    );
    crate::block_entity::ensure(&mut s.world, POS);
    {
        let entity = s.world.block_entity_mut(POS).unwrap();
        entity.nbt.insert(
            "LootTable",
            plank_nbt::Tag::String("minecraft:chests/simple_dungeon".to_owned()),
        );
        entity.nbt.insert("LootTableSeed", 42_i64);
    }
    let pickaxe = stack("minecraft:diamond_pickaxe");
    let d = digger(GameMode::Survival, &pickaxe);
    s.act(&d, DigAction::Start);
    s.tick(&d, START + 60);
    let out = s.act(&d, DigAction::Stop);
    assert!(out.broke, "the box broke");
    assert_eq!(s.block(), 0);
    let events = events(&mut s.world);
    let stacks: Vec<&ItemStack> = events
        .iter()
        .filter_map(|event| match event {
            WorldEvent::SpawnItem { stack, .. } => Some(stack),
            _ => None,
        })
        .collect();
    assert_eq!(stacks.len(), 1, "{events:?}");
    let stack = stacks[0];
    assert_eq!(stack.item().name(), "minecraft:shulker_box");
    assert!(
        stack
            .get(plank_items::ComponentType::CONTAINER_LOOT)
            .is_none(),
        "the pending table is cleared on the dropped box"
    );
    let Some(plank_items::ComponentValue::Container(contents)) =
        stack.get(plank_items::ComponentType::CONTAINER)
    else {
        panic!("rolled contents in the box: {stack:?}");
    };
    assert!(
        contents.items.iter().any(Option::is_some),
        "the loot was rolled into the box"
    );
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
fn shears_wear_on_instant_blocks_other_tools_do_not() {
    // `ShearsItem.mineBlock` wears on every block but fire; `Item.mineBlock` skips instant
    // blocks (short grass has hardness 0).
    let shears = stack("minecraft:shears");
    let mut s = Session::new("minecraft:short_grass");
    let out = s.act(&digger(GameMode::Survival, &shears), DigAction::Start);
    assert!(out.broke);
    assert_eq!(out.tool_damage, 1);
    let pick = stack("minecraft:diamond_pickaxe");
    let mut s = Session::new("minecraft:short_grass");
    let out = s.act(&digger(GameMode::Survival, &pick), DigAction::Start);
    assert!(out.broke);
    assert_eq!(out.tool_damage, 0);
    // Creative players are spared by the caller (`hurtAndBreak`); the rules report nothing.
    let mut s = Session::new("minecraft:short_grass");
    let out = s.act(&digger(GameMode::Creative, &shears), DigAction::Start);
    assert_eq!(out.tool_damage, 0);
}

/// `(event, pos, except)` of the level events.
fn level_events_at(events: &[WorldEvent]) -> Vec<(i32, BlockPos, Option<i32>)> {
    events
        .iter()
        .filter_map(|e| match e {
            WorldEvent::LevelEvent {
                event, pos, except, ..
            } => Some((*event, *pos, *except)),
            _ => None,
        })
        .collect()
}

/// The positions of the `DropResources` records.
fn drop_positions(events: &[WorldEvent]) -> Vec<BlockPos> {
    events
        .iter()
        .filter_map(|e| match e {
            WorldEvent::DropResources { pos, .. } => Some(*pos),
            _ => None,
        })
        .collect()
}

/// A door's two halves at `lower` and above it.
fn door(name: &str, world: &mut MemoryWorld, lower: BlockPos) -> BlockPos {
    use crate::blocks::families::state::with;
    let upper = BlockPos::new(lower.x, lower.y + 1, lower.z);
    world.put(lower, with(state(name), "half", "lower"));
    world.put(upper, with(state(name), "half", "upper"));
    upper
}

#[test]
fn creative_break_of_an_upper_door_half_drops_nothing() {
    // `DoublePlantBlock.preventDropFromBottomPart` (spike S8): the lower half goes first
    // without drops; the breaker sees 2001 for the upper half only, the others upper, lower,
    // upper.
    let hand = ItemStack::EMPTY;
    let mut s = Session {
        world: MemoryWorld::new(),
        random: DropRandom::new(1),
        dig: DigState::new(START),
    };
    let upper = door("minecraft:oak_door", &mut s.world, POS);
    let d = digger(GameMode::Creative, &hand);
    let out = s
        .dig
        .handle(&mut s.world, &mut s.random, &d, DigAction::Start, upper, 2);
    assert!(out.replies.is_empty());
    assert_eq!((s.world.state(POS), s.world.state(upper)), (0, 0));
    let recorded = events(&mut s.world);
    assert_eq!(
        level_events_at(&recorded),
        [
            (2001, upper, None),
            (2001, POS, Some(ID)),
            (2001, upper, Some(ID))
        ]
    );
    // Only the upper half is destroyed with drops, and a door's upper half drops nothing.
    assert_eq!(drop_positions(&recorded), [upper]);
    for event in recorded {
        s.world.context().events.push(event);
    }
    crate::loot::resolve_drop_resources(&mut s.world, &mut s.random, true);
    assert!(spawned(&events(&mut s.world)).is_empty());
}

#[test]
fn survival_upper_door_half_takes_the_lower_one_with_its_drop() {
    // No door needs a tool in 26.3 (not even iron), so in survival the lower half is
    // destroyed by its shape update after the removal, with drops.
    let hand = ItemStack::EMPTY;
    let mut random = DropRandom::new(1);
    let d = digger(GameMode::Survival, &hand);
    let mut world = MemoryWorld::new();
    let upper = door("minecraft:iron_door", &mut world, POS);
    let mut out = DigOutcome::default();
    assert!(destroy_block(&mut world, &mut random, &d, upper, &mut out));
    let events = events(&mut world);
    assert!(drop_positions(&events).contains(&POS));
    assert_eq!(
        level_events_at(&events),
        [(2001, upper, Some(ID)), (2001, POS, None)]
    );
}

#[test]
fn creative_break_of_a_bed_foot_drops_nothing() {
    use crate::blocks::families::state::{with, with_dir};
    use crate::world::Direction;
    let hand = ItemStack::EMPTY;
    let mut world = MemoryWorld::new();
    let bed = with_dir(state("minecraft:red_bed"), "facing", Direction::South);
    let head = BlockPos::new(POS.x, POS.y, POS.z + 1);
    world.put(POS, with(bed, "part", "foot"));
    world.put(head, with(bed, "part", "head"));
    let mut random = DropRandom::new(1);
    let d = digger(GameMode::Creative, &hand);
    let mut out = DigOutcome::default();
    assert!(destroy_block(&mut world, &mut random, &d, POS, &mut out));
    assert_eq!((world.state(POS), world.state(head)), (0, 0));
    let events = events(&mut world);
    assert_eq!(
        level_events_at(&events),
        [
            (2001, POS, None),
            (2001, head, Some(ID)),
            (2001, POS, Some(ID))
        ]
    );
    assert_eq!(drop_positions(&events), [POS]);
}

/// `SmallDripleafBlock` and `PitcherCropBlock` are two-high plants (`DoublePlantBlock`): a
/// creative player breaking the upper half removes the lower half first without drops.
#[test]
fn creative_break_of_an_upper_dripleaf_or_pitcher_half_drops_nothing() {
    use crate::blocks::families::state::with;
    let hand = ItemStack::EMPTY;
    let below = BlockPos::new(POS.x, POS.y - 1, POS.z);
    let upper = BlockPos::new(POS.x, POS.y + 1, POS.z);
    let pitcher = with(state("minecraft:pitcher_crop"), "age", "4");
    for (soil, plant) in [
        ("minecraft:clay", state("minecraft:small_dripleaf")),
        ("minecraft:farmland", pitcher),
    ] {
        let mut world = MemoryWorld::new();
        world.put(below, state(soil));
        world.put(POS, with(plant, "half", "lower"));
        world.put(upper, with(plant, "half", "upper"));
        let mut random = DropRandom::new(1);
        let d = digger(GameMode::Creative, &hand);
        let mut out = DigOutcome::default();
        assert!(destroy_block(&mut world, &mut random, &d, upper, &mut out));
        assert_eq!((world.state(POS), world.state(upper)), (0, 0), "{soil}");
        let events = events(&mut world);
        assert_eq!(
            level_events_at(&events),
            [
                (2001, upper, None),
                (2001, POS, Some(ID)),
                (2001, upper, Some(ID))
            ],
            "{soil}"
        );
        // Only the upper half is destroyed with drops (its loot table gives nothing).
        assert_eq!(drop_positions(&events), [upper], "{soil}");
    }
}

/// M9b S6: breaking fire or soul fire by hand sends level event 1009 to everyone and no break
/// particles (2001), in creative and in survival.
#[test]
fn breaking_fire_sends_1009_and_no_break_particles() {
    let hand = ItemStack::EMPTY;
    let below = BlockPos::new(POS.x, POS.y - 1, POS.z);
    for (mode, soil, fire) in [
        (GameMode::Creative, "minecraft:netherrack", "minecraft:fire"),
        (GameMode::Survival, "minecraft:netherrack", "minecraft:fire"),
        (
            GameMode::Survival,
            "minecraft:soul_soil",
            "minecraft:soul_fire",
        ),
    ] {
        let mut world = MemoryWorld::new();
        world.put(below, state(soil));
        world.put(POS, state(fire));
        let mut random = DropRandom::new(1);
        let d = digger(mode, &hand);
        let mut out = DigOutcome::default();
        assert!(destroy_block(&mut world, &mut random, &d, POS, &mut out));
        assert_eq!(world.state(POS), 0);
        let events = events(&mut world);
        assert_eq!(level_events_at(&events), [(1009, POS, None)], "{fire}");
    }
}

/// An extended piston at [`POS`] facing up with its head above; returns the head's position.
fn extended_piston(world: &mut MemoryWorld, base: &str) -> BlockPos {
    use crate::blocks::families::state::{with, with_bool, with_dir};
    use crate::world::Direction;
    let head = BlockPos::new(POS.x, POS.y + 1, POS.z);
    let piston = with_bool(state(base), "extended", true);
    world.put(POS, with_dir(piston, "facing", Direction::Up));
    let sticky = if base == "minecraft:sticky_piston" {
        "sticky"
    } else {
        "normal"
    };
    let arm = with(state("minecraft:piston_head"), "type", sticky);
    world.put(head, with_dir(arm, "facing", Direction::Up));
    head
}

#[test]
fn creative_break_of_a_piston_head_destroys_the_base_without_drops() {
    // `PistonHeadBlock.playerWillDestroy`: the fitting base goes first without drops; the
    // head follows by its shape update, then the breaker's particles.
    let hand = ItemStack::EMPTY;
    let mut world = MemoryWorld::new();
    let head = extended_piston(&mut world, "minecraft:sticky_piston");
    let mut random = DropRandom::new(1);
    let d = digger(GameMode::Creative, &hand);
    let mut out = DigOutcome::default();
    assert!(destroy_block(&mut world, &mut random, &d, head, &mut out));
    assert_eq!((world.state(POS), world.state(head)), (0, 0));
    let events = events(&mut world);
    assert_eq!(
        level_events_at(&events),
        [
            (2001, POS, None),
            (2001, head, None),
            (2001, head, Some(ID))
        ]
    );
    assert!(!drop_positions(&events).contains(&POS));
}

#[test]
fn survival_break_of_a_piston_head_drops_the_base() {
    // Without the creative rule the head's removal destroys the base with its drops.
    let hand = ItemStack::EMPTY;
    let mut world = MemoryWorld::new();
    let head = extended_piston(&mut world, "minecraft:piston");
    let mut random = DropRandom::new(1);
    let d = digger(GameMode::Survival, &hand);
    let mut out = DigOutcome::default();
    assert!(destroy_block(&mut world, &mut random, &d, head, &mut out));
    assert_eq!((world.state(POS), world.state(head)), (0, 0));
    assert!(drop_positions(&events(&mut world)).contains(&POS));
}

/// A session on a chest at [`POS`] whose `LootTable` was never rolled.
fn loot_chest() -> Session {
    let mut s = Session::new("minecraft:air");
    let chest = state("minecraft:chest");
    s.world
        .set_block_default(POS, chest, crate::world::flags::UpdateFlags::ALL);
    s.world.block_entity_mut(POS).unwrap().nbt.insert(
        "LootTable",
        plank_nbt::Tag::String("minecraft:chests/simple_dungeon".to_owned()),
    );
    events(&mut s.world);
    s
}

#[test]
fn breaking_a_container_with_a_pending_loot_table_rolls_it_and_drops_the_loot() {
    // `Containers.dropContents` reads every slot, which unpacks the table with no player:
    // the loot drops, in survival and (as vanilla) in creative.
    let hand = ItemStack::EMPTY;
    let d = digger(GameMode::Survival, &hand);
    let mut s = loot_chest();
    s.act(&d, DigAction::Start);
    // Chest by hand: 1 / 2.5 / 30 per tick, STOP accepted from (ticks + 1) / 75 >= 0.7.
    s.tick(&d, START + 60);
    events(&mut s.world);
    let out = s.act(&d, DigAction::Stop);
    assert!(out.broke);
    assert!(!out.break_cancelled);
    assert_eq!(s.block(), 0);
    let dropped = spawned(&events(&mut s.world));
    // The dungeon table gives at least three stacks.
    assert!(dropped.len() >= 3, "{dropped:?}");

    let mut s = loot_chest();
    let out = s.act(&digger(GameMode::Creative, &hand), DigAction::Start);
    assert!(out.broke);
    assert_eq!(s.block(), 0);
    assert!(spawned(&events(&mut s.world)).len() >= 3);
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
    // A creative level-1 operator cannot break a command block either (vanilla's
    // gamemaster right gates every game-master block's break).
    let mut s = Session::new("minecraft:command_block");
    let mut d = digger(GameMode::Creative, &hand);
    d.op_level = 1;
    assert!(!s.act(&d, DigAction::Start).broke);
    let mut s = Session::new("minecraft:structure_block");
    let mut d = digger(GameMode::Creative, &hand);
    d.op_level = 1;
    let out = s.act(&d, DigAction::Start);
    assert!(!out.broke);
    assert_eq!(out.replies, [DigReply::BlockUpdate(POS)]);
}

#[test]
fn ice_melts_over_water_unless_silk_touch() {
    let pick = stack("minecraft:iron_pickaxe");
    let d = digger(GameMode::Survival, &pick);
    for (block, below) in [
        ("minecraft:ice", "minecraft:water"),
        ("minecraft:frosted_ice", "minecraft:water"),
    ] {
        let mut s = Session::new(block);
        s.world
            .put(BlockPos::new(POS.x, POS.y - 1, POS.z), state(below));
        s.act(&d, DigAction::Start);
        s.tick(&d, START + 30);
        let out = s.act(&d, DigAction::Stop);
        assert!(out.broke, "{block}");
        assert_eq!(s.block(), state("minecraft:water"), "{block}");
    }
}

/// `BrittleIceBlock.meltsInto` is air, so a broken brittle ice leaves air over water and over
/// stone; ice and frosted ice keep melting into water.
#[test]
fn brittle_ice_melts_into_air() {
    let pick = stack("minecraft:iron_pickaxe");
    let d = digger(GameMode::Survival, &pick);
    for below in ["minecraft:water", "minecraft:stone"] {
        let mut s = Session::new("minecraft:brittle_ice");
        s.world
            .put(BlockPos::new(POS.x, POS.y - 1, POS.z), state(below));
        s.act(&d, DigAction::Start);
        s.tick(&d, START + 30);
        let out = s.act(&d, DigAction::Stop);
        assert!(out.broke, "{below}");
        assert_eq!(s.block(), 0, "{below}");
    }
}

/// Where water evaporates, `IceBlock.playerDestroy` only removes the block in both versions.
#[test]
fn ice_is_removed_where_water_evaporates() {
    let pick = stack("minecraft:iron_pickaxe");
    let d = digger(GameMode::Survival, &pick);
    let mut s = Session::new("minecraft:ice");
    s.world.put(
        BlockPos::new(POS.x, POS.y - 1, POS.z),
        state("minecraft:water"),
    );
    s.world.context().environment.water_evaporates = true;
    s.act(&d, DigAction::Start);
    s.tick(&d, START + 30);
    let out = s.act(&d, DigAction::Stop);
    assert!(out.broke);
    assert_eq!(s.block(), 0);
}

/// ADR 0022: `block.break` asked where Paper fires `BlockBreakEvent`.
mod hooks {
    use std::sync::Arc;

    use super::*;
    use crate::hooks::recording::{Answer, Call, RecordingHooks};
    use crate::hooks::{BlockBreak, BreakChange, HookId, Observed, PlayerRef};

    fn hooked(block: &str) -> (Session, Arc<RecordingHooks>) {
        let mut s = Session::new(block);
        let hooks = Arc::new(RecordingHooks::new());
        s.world.context().hooks = hooks.clone();
        (s, hooks)
    }

    const PLAYER: PlayerRef = PlayerRef {
        entity_id: ID,
        uuid: 0x1234,
    };

    #[test]
    fn allowed_break_is_asked_and_observed() {
        let (mut s, hooks) = hooked("minecraft:torch");
        let hand = ItemStack::EMPTY;
        let out = s.act(&digger(GameMode::Survival, &hand), DigAction::Start);
        assert!(out.broke);
        let torch = state("minecraft:torch");
        assert_eq!(
            hooks.calls(),
            [Call::BlockBreak(
                crate::hooks::Scope::level("minecraft:overworld"),
                BlockBreak {
                    player: PLAYER,
                    pos: POS,
                    state: torch
                }
            )]
        );
        assert_eq!(
            s.world.context().events.observed,
            [Observed::BlockBroken {
                player: PLAYER,
                pos: POS,
                state: torch
            }]
        );
    }

    #[test]
    fn cancelled_break_resends_the_block_and_its_entity() {
        let (mut s, hooks) = hooked("minecraft:torch");
        hooks.answer(HookId::BlockBreak, Answer::Cancel);
        let hand = ItemStack::EMPTY;
        let out = s.act(&digger(GameMode::Survival, &hand), DigAction::Start);
        assert!(!out.broke);
        assert!(out.break_cancelled);
        assert_eq!(
            out.replies,
            [
                DigReply::BlockUpdate(POS),
                DigReply::AckNowWithBlockEntity(POS)
            ]
        );
        assert_eq!(s.block(), state("minecraft:torch"));
        assert!(events(&mut s.world).is_empty());
        assert!(s.world.context().events.observed.is_empty());
    }

    /// `TripWireBlock.playerWillDestroy`: breaking a string with shears in the main hand
    /// disarms it (`disarmed`, the `shear` game event), so the removal leaves both hooks
    /// detached and unpowered; breaking it empty-handed pulses the hooks instead.
    #[test]
    fn shears_disarm_a_tripwire_string() {
        use crate::blocks::families::state::get_bool;
        let hook_west = POS;
        let string_a = BlockPos::new(POS.x + 1, POS.y, POS.z);
        let string_b = BlockPos::new(POS.x + 2, POS.y, POS.z);
        let hook_east = BlockPos::new(POS.x + 3, POS.y, POS.z);
        let setup = |world: &mut MemoryWorld| {
            world.put(
                hook_west,
                crate::blocks::families::state::with_dir(
                    state("minecraft:tripwire_hook"),
                    "facing",
                    crate::world::Direction::East,
                ),
            );
            world.put(
                hook_east,
                crate::blocks::families::state::with_dir(
                    state("minecraft:tripwire_hook"),
                    "facing",
                    crate::world::Direction::West,
                ),
            );
            for pos in [string_a, string_b] {
                world.put(
                    pos,
                    crate::blocks::families::state::with_bool(
                        crate::blocks::families::state::with_bool(
                            state("minecraft:tripwire"),
                            "east",
                            true,
                        ),
                        "west",
                        true,
                    ),
                );
            }
            // Arm the line the way placing the second hook does.
            let west = world.state(hook_west);
            crate::redstone::tripwire::hook_set_placed_by(world, west, hook_west);
            world.listen(string_a, 16);
            world.take_game_events();
        };
        for (hand_name, powered) in [("minecraft:shears", false), ("minecraft:stick", true)] {
            let mut world = MemoryWorld::new();
            setup(&mut world);
            assert!(get_bool(world.state(hook_west), "attached"), "{hand_name}");
            let mut facts = crate::world::PlayerFacts::standing(
                ID,
                Vec3::new(
                    f64::from(POS.x) + 0.5,
                    f64::from(POS.y),
                    f64::from(POS.z) + 0.5,
                ),
            );
            facts.hands[0] = ItemId::from_name(hand_name).unwrap();
            world.add_player(facts);
            let hand = stack(hand_name);
            let d = digger(GameMode::Survival, &hand);
            let mut random = DropRandom::new(1);
            let mut out = DigOutcome::default();
            assert!(
                destroy_block(&mut world, &mut random, &d, string_a, &mut out),
                "{hand_name}"
            );
            assert_eq!(world.state(string_a), 0, "{hand_name}");
            for hook in [hook_west, hook_east] {
                let hook_state = world.state(hook);
                assert_eq!(
                    get_bool(hook_state, "powered"),
                    powered,
                    "{hand_name} {hook:?}"
                );
                assert_eq!(
                    get_bool(hook_state, "attached"),
                    powered,
                    "{hand_name} {hook:?}"
                );
            }
            let events = events(&mut world);
            assert_eq!(spawned(&events), [("minecraft:string", 1)], "{hand_name}");
            let posts = world.take_game_events();
            let shears: Vec<_> = posts
                .iter()
                .filter(|post| post.event == crate::world::game_event::GameEvent::SHEAR)
                .collect();
            assert_eq!(
                shears.len(),
                usize::from(hand_name.ends_with("shears")),
                "{hand_name}"
            );
        }
    }

    #[test]
    fn modified_break_can_drop_nothing() {
        let (mut s, hooks) = hooked("minecraft:torch");
        hooks.answer(
            HookId::BlockBreak,
            Answer::Break(BreakChange { drop_items: false }),
        );
        let hand = ItemStack::EMPTY;
        let out = s.act(&digger(GameMode::Survival, &hand), DigAction::Start);
        assert!(out.broke);
        let events = events(&mut s.world);
        assert_eq!(level_events(&events), [(2001, Some(ID))]);
        assert!(spawned(&events).is_empty());
    }
}

/// `Block.playerDestroy` awards `mined` only outside creative and with the correct tool;
/// `ItemStack.mineBlock` counts a tool's use (never in creative, where drops are prevented).
#[test]
fn mined_statistic_needs_the_correct_tool_and_no_creative() {
    use crate::award::RecordingAwards;

    let cases = [
        // (mode, tool, block, mined, used)
        (
            GameMode::Survival,
            Some("minecraft:diamond_pickaxe"),
            "minecraft:stone",
            1,
            1,
        ),
        (
            GameMode::Survival,
            Some("minecraft:diamond_shovel"),
            "minecraft:stone",
            0,
            1,
        ),
        (GameMode::Survival, None, "minecraft:dirt", 1, 0),
        (
            GameMode::Creative,
            Some("minecraft:diamond_pickaxe"),
            "minecraft:stone",
            0,
            0,
        ),
    ];
    for (mode, tool, block, mined, used) in cases {
        let mut world = world_with(block);
        let recording = RecordingAwards::default();
        world.context().award = Box::new(recording.clone());
        let hand = tool.map_or(ItemStack::EMPTY, stack);
        let d = digger(mode, &hand);
        let mut random = DropRandom::new(1);
        let mut out = DigOutcome::default();
        assert!(destroy_block(&mut world, &mut random, &d, POS, &mut out));
        assert_eq!(world.state(POS), 0, "{block} removed");
        let log: Vec<String> = recording.log.lock().unwrap().clone();
        let mined_lines: Vec<&String> = log.iter().filter(|l| l.contains(":Mined:")).collect();
        assert_eq!(
            mined_lines.len(),
            mined,
            "{block} mined ({mode:?}, {tool:?}): {log:?}"
        );
        if mined > 0 {
            assert_eq!(
                mined_lines[0],
                &format!("award:{ID}:Mined:{block}:1"),
                "{block} ({mode:?})"
            );
        }
        let used_lines: Vec<&String> = log.iter().filter(|l| l.contains(":Used:")).collect();
        assert_eq!(
            used_lines.len(),
            used,
            "{block} used ({mode:?}, {tool:?}): {log:?}"
        );
        if let Some(tool) = tool {
            assert_eq!(
                used_lines.first().copied(),
                (used > 0)
                    .then(|| format!("award:{ID}:Used:{tool}:1"))
                    .as_ref(),
                "{tool} ({mode:?})"
            );
        }
    }
}

/// The debug stick never breaks a block: a left-click selects the block's next property
/// and sends its message, and the held stack's new component comes back in the outcome.
#[test]
fn debug_stick_selects_instead_of_breaking() {
    let mut s = Session::new("minecraft:oak_stairs");
    let stick = stack("minecraft:debug_stick");
    let who = Digger {
        op_level: 2,
        ..digger(GameMode::Creative, &stick)
    };
    let out = s.act(&who, DigAction::Start);
    assert!(!out.broke);
    assert_eq!(s.block(), state("minecraft:oak_stairs"));
    let (key, args) = out.message.expect("the select message");
    assert_eq!(key, "item.minecraft.debug_stick.select");
    assert_eq!(args, ["facing", "north"]);
    let held = out.held_item.expect("the changed stack");
    // The next left-click selects the next property; the state is untouched.
    let who = Digger {
        op_level: 2,
        ..digger(GameMode::Creative, &held)
    };
    let out = s.act(&who, DigAction::Start);
    let (key, args) = out.message.expect("the select message");
    assert_eq!(key, "item.minecraft.debug_stick.select");
    assert_eq!(args, ["half", "bottom"]);
    assert_eq!(s.block(), state("minecraft:oak_stairs"));
}

/// A pending delayed destroy takes the tick even while another block is being dug.
#[test]
fn a_delayed_destroy_goes_before_the_block_being_dug() {
    let hand = ItemStack::EMPTY;
    let d = digger(GameMode::Survival, &hand);
    let mut s = Session::new("minecraft:stone");
    let other = BlockPos::new(1, 64, 2);
    s.world.put(other, state("minecraft:stone"));
    s.act(&d, DigAction::Start);
    s.tick(&d, START + 60);
    s.act(&d, DigAction::Stop);
    s.dig
        .handle(&mut s.world, &mut s.random, &d, DigAction::Start, other, 1);
    assert!(s.dig.has_delayed_destroy() && s.dig.is_destroying());
    events(&mut s.world);
    s.tick(&d, START + 61);
    assert!(level_events(&events(&mut s.world)).is_empty());
    // The delayed block vanishes: that tick only drops the delayed destroy.
    s.world.put(POS, 0);
    s.tick(&d, START + 62);
    assert!(!s.dig.has_delayed_destroy());
    assert!(events(&mut s.world).is_empty());
    s.tick(&d, START + 63);
    assert_eq!(level_events(&events(&mut s.world)).len(), 1);
}

#[test]
fn digging_a_vanished_block_clears_the_overlay() {
    let hand = ItemStack::EMPTY;
    let d = digger(GameMode::Survival, &hand);
    let mut s = Session::new("minecraft:stone");
    s.act(&d, DigAction::Start);
    events(&mut s.world);
    s.world.put(POS, 0);
    s.tick(&d, START + 1);
    assert!(!s.dig.is_destroying());
    let seen = events(&mut s.world);
    assert_eq!(destructions(&seen), [-1]);
    assert!(level_events(&seen).is_empty());
}

#[test]
fn a_new_crack_stage_goes_before_the_tick_particles() {
    let hand = ItemStack::EMPTY;
    let d = digger(GameMode::Survival, &hand);
    let mut s = Session::new("minecraft:stone");
    s.act(&d, DigAction::Start);
    events(&mut s.world);
    s.tick(&d, START + 14);
    let seen = events(&mut s.world);
    assert!(matches!(
        seen[..],
        [
            WorldEvent::BlockDestruction { progress: 1, .. },
            WorldEvent::LevelEvent { .. }
        ]
    ));
}

/// A stack Plank cannot decode: an item it does not know.
fn undecodable(slot: i8) -> plank_nbt::Compound {
    plank_nbt::Compound::new()
        .with("id", "mymod:thing")
        .with("count", 1)
        .with("Slot", slot)
}

/// A dig session on a `block` whose block entity holds `stored` under `key`.
fn holding(block: &str, key: &str, stored: &plank_nbt::Compound) -> Session {
    use plank_nbt::Tag;
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut s = Session::new("minecraft:air");
    s.world
        .set_block_default(POS, state(block), crate::world::flags::UpdateFlags::ALL);
    let value = if key == "Items" {
        Tag::List(vec![Tag::Compound(stored.clone())])
    } else {
        Tag::Compound(stored.clone())
    };
    let entity = s.world.block_entity_mut(POS).expect("a block entity");
    entity.nbt.insert(key, value);
    events(&mut s.world);
    s
}

const HOLDERS: [(&str, &str); 6] = [
    ("minecraft:chest", "Items"),
    ("minecraft:red_shulker_box", "Items"),
    ("minecraft:furnace", "Items"),
    ("minecraft:decorated_pot", "item"),
    ("minecraft:lectern", "Book"),
    ("minecraft:jukebox", "RecordItem"),
];

/// Breaking a container would destroy a stack Plank cannot decode: the break is refused and
/// the client gets the block back. A container with ordinary contents breaks.
#[test]
fn a_container_with_an_undecodable_stack_cannot_be_broken() {
    let hand = ItemStack::EMPTY;
    let creative = digger(GameMode::Creative, &hand);
    for (block, key) in HOLDERS {
        let mut s = holding(block, key, &undecodable(0));
        let before = s.world.block_entity(POS).unwrap().nbt.clone();
        let out = s.act(&creative, DigAction::Start);
        assert!(!out.broke, "{block}");
        assert!(out.replies.contains(&DigReply::BlockUpdate(POS)), "{block}");
        assert_eq!(s.block(), state(block), "{block}");
        assert_eq!(s.world.block_entity(POS).unwrap().nbt, before, "{block}");
        assert!(spawned(&events(&mut s.world)).is_empty(), "{block}");

        let ordinary = plank_nbt::Compound::new()
            .with("id", "minecraft:stone")
            .with("count", 1)
            .with("Slot", 0i8);
        let mut s = holding(block, key, &ordinary);
        assert!(s.act(&creative, DigAction::Start).broke, "{block}");
        assert_eq!(s.block(), 0, "{block}");
    }
}

/// The other removals that would drop the contents are refused too: a destroy with drops
/// (a projectile, a wither) and a plain block change (fire).
#[test]
fn no_block_change_removes_an_undecodable_stack() {
    use crate::world::flags::UpdateFlags;
    for (block, key) in HOLDERS {
        let mut s = holding(block, key, &undecodable(0));
        assert!(
            !crate::world::destroy_block(&mut s.world, POS, true, None, 512),
            "{block}"
        );
        assert!(events(&mut s.world).iter().all(|event| !matches!(
            event,
            WorldEvent::DropResources { .. } | WorldEvent::SpawnItem { .. }
        )));
        assert!(
            !s.world.set_block_default(POS, 0, UpdateFlags::ALL),
            "{block}"
        );
        assert_eq!(s.block(), state(block), "{block}");
        assert!(s.world.block_entity(POS).is_some(), "{block}");
    }
}

/// Every stored bee with its target.
fn bees(world: &MemoryWorld) -> Vec<Option<crate::entity::EntityRef>> {
    world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob)
                if crate::entity::mob::kinds::bee::is_bee(&mob.species) =>
            {
                Some(mob.mob.target)
            }
            _ => None,
        })
        .collect()
}

/// A bee nest at `POS` with `stored` bees inside and `honey`, its digger standing by it.
fn hive_session(stored: usize, honey: i32) -> Session {
    let mut s = Session::new("minecraft:air");
    let nest =
        crate::blocks::families::state::with_int(state("minecraft:bee_nest"), "honey_level", honey);
    s.world
        .set_block_default(POS, nest, crate::world::flags::UpdateFlags::ALL);
    crate::block_entity::ensure(&mut s.world, POS);
    {
        let live = s.world.context().block_entities.get_mut(POS).unwrap();
        let crate::block_entity::LiveState::Beehive(hive) = &mut live.state else {
            panic!("a beehive live state");
        };
        hive.stored = (0..stored)
            .map(|_| crate::block_entity::beehive::Occupant {
                entity_data: plank_nbt::Compound::new().with("id", "minecraft:bee"),
                ticks_in_hive: 0,
                min_ticks_in_hive: 600,
                exit_tick_counter: 0,
            })
            .collect();
    }
    crate::block_entity::write_through(&mut s.world, POS);
    s.world.add_player(crate::world::PlayerFacts::standing(
        ID,
        Vec3::new(0.5, 64.0, 0.5),
    ));
    events(&mut s.world);
    s
}

fn silk_touch_pickaxe() -> ItemStack {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    let mut pickaxe = stack("minecraft:diamond_pickaxe");
    let levels = BTreeMap::from([(
        plank_items::registry::Ref::from_name("minecraft:silk_touch").unwrap(),
        1,
    )]);
    pickaxe.set(
        plank_items::ComponentType::ENCHANTMENTS,
        plank_items::ComponentValue::Enchantments(Arc::new(
            plank_items::components::records::Enchantments { levels },
        )),
    );
    pickaxe
}

/// Mines the block at `POS` in survival; whether it broke.
fn mine(s: &mut Session, tool: &ItemStack) -> bool {
    let d = digger(GameMode::Survival, tool);
    if s.act(&d, DigAction::Start).broke {
        return true;
    }
    s.tick(&d, START + 200);
    s.act(&d, DigAction::Stop).broke
}

fn spawned_stacks(events: &[WorldEvent]) -> Vec<ItemStack> {
    events
        .iter()
        .filter_map(|e| match e {
            WorldEvent::SpawnItem { stack, .. } => Some(stack.clone()),
            _ => None,
        })
        .collect()
}

fn bees_in(stack: &ItemStack) -> usize {
    match stack.get(plank_items::ComponentType::BEES) {
        Some(plank_items::ComponentValue::Bees(bees)) => bees.len(),
        _ => 0,
    }
}

/// `BeehiveBlock.playerDestroy`: without Silk Touch the stored bees come out after the
/// digger and the idle bees around take them as their target; the trigger counts the bees
/// that stayed inside.
#[test]
fn breaking_a_hive_releases_and_angers_its_bees() {
    let mut s = hive_session(2, 0);
    s.world.add_mob("minecraft:bee", Vec3::new(5.5, 64.0, 2.5));
    let awards = crate::award::RecordingAwards::default();
    s.world.context().award = Box::new(awards.clone());
    assert!(mine(&mut s, &ItemStack::EMPTY));
    let angry = Some(crate::entity::EntityRef::Player(ID));
    assert_eq!(bees(&s.world), [angry, angry, angry]);
    let facts = awards.facts.lock().unwrap().clone();
    assert_eq!(facts.len(), 1, "{facts:?}");
    assert_eq!(facts[0].2.num_bees, Some(0));
}

/// With Silk Touch the bees stay in the dropped nest, and nobody is angered.
#[test]
fn silk_touch_keeps_the_bees_in_the_dropped_nest() {
    let mut s = hive_session(2, 0);
    s.world.add_mob("minecraft:bee", Vec3::new(5.5, 64.0, 2.5));
    assert!(mine(&mut s, &silk_touch_pickaxe()));
    assert_eq!(bees(&s.world), [None], "no release and no anger");
    let drops = spawned_stacks(&events(&mut s.world));
    assert_eq!(drops.len(), 1, "{drops:?}");
    assert_eq!(drops[0].item().name(), "minecraft:bee_nest");
    assert_eq!(bees_in(&drops[0]), 2);
}

/// `BeehiveBlock.playerWillDestroy`: a creative break releases and angers nothing; a nest
/// with bees or honey drops itself with them, an empty one drops nothing.
#[test]
fn a_creative_break_drops_a_filled_nest_with_its_bees() {
    let hand = ItemStack::EMPTY;
    let mut s = hive_session(2, 3);
    s.world.add_mob("minecraft:bee", Vec3::new(5.5, 64.0, 2.5));
    assert!(
        s.act(&digger(GameMode::Creative, &hand), DigAction::Start)
            .broke
    );
    assert_eq!(bees(&s.world), [None]);
    let drops = spawned_stacks(&events(&mut s.world));
    assert_eq!(drops.len(), 1, "{drops:?}");
    assert_eq!(drops[0].item().name(), "minecraft:bee_nest");
    assert_eq!(bees_in(&drops[0]), 2);
    let Some(plank_items::ComponentValue::BlockState(props)) =
        drops[0].get(plank_items::ComponentType::BLOCK_STATE)
    else {
        panic!("the honey level: {drops:?}");
    };
    assert_eq!(
        props.properties.get("honey_level").map(String::as_str),
        Some("3")
    );

    // Honey alone is enough; nothing at all, or no block drops, is not.
    for (stored, honey, block_drops, dropped) in
        [(0, 1, true, 1), (0, 0, true, 0), (2, 0, false, 0)]
    {
        let mut s = hive_session(stored, honey);
        let mut d = digger(GameMode::Creative, &hand);
        d.block_drops = block_drops;
        assert!(s.act(&d, DigAction::Start).broke);
        assert_eq!(
            spawned_stacks(&events(&mut s.world)).len(),
            dropped,
            "{stored} bees, honey {honey}, drops {block_drops}"
        );
    }
}

fn clutch(eggs: i32) -> u16 {
    use crate::blocks::families::state::with_int;
    with_int(
        with_int(state("minecraft:turtle_egg"), "eggs", eggs),
        "hatch",
        1,
    )
}

/// The block break particles (level event 2001), without the digging progress events.
fn break_particles(events: &[WorldEvent]) -> Vec<(i32, Option<i32>)> {
    level_events(events)
        .into_iter()
        .filter(|(event, _)| *event == 2001)
        .collect()
}

fn egg_breaks(events: &[WorldEvent]) -> usize {
    let sound = crate::blocks::sign::sound_id("minecraft:entity.turtle.egg_break").unwrap();
    events
        .iter()
        .filter(|e| matches!(e, WorldEvent::Sound { sound: s, .. } if *s == sound))
        .count()
}

/// `TurtleEggBlock.playerDestroy`: a survival break puts the clutch back with one egg less,
/// with Silk Touch or without block drops too; the last egg only sounds; a creative break
/// takes the whole block.
#[test]
fn breaking_a_turtle_egg_clutch_takes_one_egg() {
    use crate::world::game_event::GameEvent;

    let silk = silk_touch_pickaxe();
    let hand = ItemStack::EMPTY;
    for (tool, block_drops, dropped) in [(&hand, true, 0), (&silk, true, 1), (&hand, false, 0)] {
        let mut s = Session::new("minecraft:air");
        s.world.put(POS, clutch(4));
        s.world.listen(POS, 16);
        let mut d = digger(GameMode::Survival, tool);
        d.block_drops = block_drops;
        s.act(&d, DigAction::Start);
        s.tick(&d, START + 200);
        assert!(s.act(&d, DigAction::Stop).broke);
        assert_eq!(s.block(), clutch(3), "one egg less, the hatch stage kept");
        let happened = events(&mut s.world);
        assert_eq!(egg_breaks(&happened), 1);
        assert_eq!(spawned_stacks(&happened).len(), dropped);
        // The breaker's own client plays its particles; the put-back ones go to everyone.
        assert_eq!(break_particles(&happened), [(2001, Some(ID)), (2001, None)]);
        let posts: Vec<_> = s
            .world
            .take_game_events()
            .into_iter()
            .filter(|post| post.event == GameEvent::BLOCK_DESTROY)
            .map(|post| post.context.source)
            .collect();
        assert_eq!(posts, [Some(crate::entity::EntityRef::Player(ID)), None]);
    }

    let mut s = Session::new("minecraft:air");
    s.world.put(POS, clutch(1));
    assert!(mine(&mut s, &hand));
    assert_eq!(s.block(), 0);
    let happened = events(&mut s.world);
    assert_eq!(egg_breaks(&happened), 1);
    assert_eq!(break_particles(&happened), [(2001, Some(ID))]);

    let mut s = Session::new("minecraft:air");
    s.world.put(POS, clutch(4));
    assert!(
        s.act(&digger(GameMode::Creative, &hand), DigAction::Start)
            .broke
    );
    assert_eq!(s.block(), 0);
    assert_eq!(egg_breaks(&events(&mut s.world)), 0);
}

/// Paper captures what a break spawns and drops none of it once `block.break` turned the
/// drops off: the creative hive and shulker box drops too, and no `bee_nest_destroyed`.
#[test]
fn a_break_without_drop_items_spawns_and_triggers_nothing() {
    use crate::hooks::recording::{Answer, RecordingHooks};
    use crate::hooks::{BreakChange, HookId};
    use plank_nbt::{Compound, Tag};

    let no_drops = || {
        let hooks = std::sync::Arc::new(RecordingHooks::new());
        hooks.answer(
            HookId::BlockBreak,
            Answer::Break(BreakChange { drop_items: false }),
        );
        hooks
    };
    let hand = ItemStack::EMPTY;

    let mut hive = hive_session(2, 3);
    hive.world.context().hooks = no_drops();
    assert!(
        hive.act(&digger(GameMode::Creative, &hand), DigAction::Start)
            .broke
    );
    assert!(spawned_stacks(&events(&mut hive.world)).is_empty());

    let mut shulker = Session::new("minecraft:shulker_box");
    shulker.world.put(POS, 0);
    shulker.world.set_block_default(
        POS,
        state("minecraft:shulker_box"),
        crate::world::flags::UpdateFlags::ALL,
    );
    crate::block_entity::ensure(&mut shulker.world, POS);
    let stone = Compound::new()
        .with("Slot", Tag::Byte(0))
        .with("id", "minecraft:stone")
        .with("count", 1_i32);
    shulker
        .world
        .block_entity_mut(POS)
        .unwrap()
        .nbt
        .insert("Items", Tag::List(vec![Tag::Compound(stone)]));
    events(&mut shulker.world);
    shulker.world.context().hooks = no_drops();
    assert!(
        shulker
            .act(&digger(GameMode::Creative, &hand), DigAction::Start)
            .broke
    );
    assert!(spawned_stacks(&events(&mut shulker.world)).is_empty());

    let mut mined = hive_session(2, 0);
    let awards = crate::award::RecordingAwards::default();
    mined.world.context().award = Box::new(awards.clone());
    mined.world.context().hooks = no_drops();
    assert!(mine(&mut mined, &hand));
    let facts = awards.facts.lock().unwrap().clone();
    assert!(facts.is_empty(), "{facts:?}");
}

/// A player's break of a chest holding an item Plank cannot read is refused, in survival and
/// in creative: the chest stays with everything in it and nothing drops.
#[test]
fn a_chest_with_an_unreadable_item_is_not_broken_by_a_player() {
    use plank_nbt::{Compound, Tag};

    plank_mojang::testing::install_registries().expect("official server jar");
    let pickaxe = stack("minecraft:diamond_pickaxe");
    for mode in [GameMode::Survival, GameMode::Creative] {
        let mut world = MemoryWorld::new();
        let chest = plank_data::blocks::default_state("minecraft:chest").unwrap();
        world.set_block_default(POS, chest, crate::world::flags::UpdateFlags::ALL);
        let item = |slot: i8, id: &str| {
            Tag::Compound(
                Compound::new()
                    .with("Slot", Tag::Byte(slot))
                    .with("id", id)
                    .with("count", 1_i32),
            )
        };
        world.block_entity_mut(POS).expect("a chest").nbt.insert(
            "Items",
            Tag::List(vec![item(0, "minecraft:stone"), item(1, "mod:thing")]),
        );
        world.context().events.drain().for_each(drop);
        let before = world.block_entity(POS).cloned();
        let mut out = DigOutcome::default();
        let broke = destroy_block(
            &mut world,
            &mut DropRandom::new(1),
            &digger(mode, &pickaxe),
            POS,
            &mut out,
        );
        assert!(!broke && out.break_cancelled, "{mode:?}");
        assert_eq!(world.block_entity(POS).cloned(), before, "{mode:?}");
        assert!(spawned(&events(&mut world)).is_empty(), "{mode:?}");
    }
}
