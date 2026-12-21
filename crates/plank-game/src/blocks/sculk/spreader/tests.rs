//! Tests of the sculk spreader: the cursor list rules, its saved form, and the draw order of
//! a step (a step that only counts its update delay draws nothing).

use plank_types::BlockPos;

use super::*;
use crate::blocks::sculk::FaceSet;
use crate::world::game_event::{VibrationInfo, VibrationSelector};
use crate::world::memory::MemoryWorld;

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn s(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

/// A world with a stone floor at y = -1 and air above.
fn floored() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -3..=3 {
        for z in -3..=3 {
            world.put(p(x, -1, z), s("stone"));
        }
    }
    world
}

#[test]
fn cursors_split_at_a_thousand_and_cap_at_thirty_two() {
    let mut spreader = SculkSpreader::level();
    spreader.add_cursors(p(0, 0, 0), 2500);
    let charges: Vec<i32> = spreader.cursors().iter().map(|c| c.charge).collect();
    assert_eq!(charges, [1000, 1000, 500]);
    spreader.add_cursors(p(0, 0, 0), 1000 * 40);
    assert_eq!(spreader.cursors().len(), MAX_CURSORS);
    spreader.clear();
    assert!(spreader.cursors().is_empty());
}

#[test]
fn cursor_saved_form_round_trips() {
    let cursor = ChargeCursor {
        pos: p(-3, 70, 12),
        charge: 321,
        update_delay: 4,
        decay_delay: 0,
        facings: Some(FaceSet::of([Direction::Up, Direction::North])),
    };
    let Tag::Compound(encoded) = cursor.encode() else {
        panic!("a cursor encodes as a compound");
    };
    assert_eq!(ChargeCursor::decode(&encoded), Some(cursor));
    // Defaults are left out like the codec's optional fields.
    let plain = ChargeCursor::new(p(1, 2, 3), 5);
    let Tag::Compound(encoded) = plain.encode() else {
        panic!()
    };
    assert!(!encoded.contains_key("update_delay"));
    assert!(!encoded.contains_key("facings"));
    assert_eq!(ChargeCursor::decode(&encoded), Some(plain));
    // A cursor without a position does not decode.
    assert_eq!(ChargeCursor::decode(&Compound::new()), None);
}

#[test]
fn a_spreader_saves_its_cursors() {
    let mut spreader = SculkSpreader::level();
    spreader.add_cursors(p(1, 2, 3), 40);
    let mut nbt = Compound::new();
    spreader.save(&mut nbt);
    let mut loaded = SculkSpreader::level();
    loaded.load(&nbt);
    assert_eq!(loaded.cursors(), spreader.cursors());
    // A loaded list is capped at 32.
    let one = spreader.cursors()[0].encode();
    nbt.insert("cursors", Tag::List(vec![one; 40]));
    loaded.load(&nbt);
    assert_eq!(loaded.cursors().len(), MAX_CURSORS);
}

#[test]
fn an_update_delay_step_draws_nothing() {
    let mut world = floored();
    world.put(p(0, 0, 0), s("sculk"));
    let mut cursor = ChargeCursor::new(p(0, 0, 0), 100);
    cursor.update_delay = 3;
    let spreader = SculkSpreader::level();
    let before = world.context_ref().random.clone();
    let mut random = before.clone();
    cursor.update(&mut world, p(0, 0, 0), &mut random, &spreader, true);
    assert_eq!(cursor.update_delay, 2);
    assert_eq!(random, before);
}

#[test]
fn a_step_on_sculk_keeps_its_charge_and_defers_the_next() {
    let mut world = floored();
    world.put(p(0, 0, 0), s("sculk"));
    let spreader = SculkSpreader::level();
    let mut cursor = ChargeCursor::new(p(0, 0, 0), 100);
    let mut random = crate::loot::random::LegacyRandom::new(7);
    cursor.update(&mut world, p(0, 0, 0), &mut random, &spreader, true);
    // The sculk block's charge rule either keeps the charge (and moves) or spends it on a
    // growth; with no room above and a charge well under the growth cost it keeps it.
    assert!(cursor.charge > 0);
    assert_eq!(cursor.update_delay, 1);
    assert!(cursor.facings.is_some());
}

#[test]
fn a_cursor_merges_into_an_existing_one() {
    let mut a = ChargeCursor::new(p(1, 0, 0), 400);
    a.update_delay = 3;
    let b = ChargeCursor::new(p(1, 0, 0), 200);
    a.merge_with(&b);
    assert_eq!(a.charge, 600);
    assert_eq!(a.update_delay, 0);
}

#[test]
fn an_unreasonable_cursor_is_dropped() {
    let mut world = floored();
    let mut spreader = SculkSpreader::level();
    spreader.add_cursors(p(0, 0, 0), 10);
    spreader.add_cursors(p(2000, 0, 0), 10);
    spreader.update_cursors(&mut world, p(0, 0, 0), true);
    assert!(spreader.cursors().iter().all(|c| c.pos.x < 2000));
    assert_eq!(spreader.cursors().len(), 1);
}

#[test]
fn world_generation_stays_within_twelve_blocks() {
    let spreader = SculkSpreader::world_gen();
    assert!(can_move_to_pos(p(0, 0, 0), p(12, 0, 0), &spreader));
    assert!(!can_move_to_pos(p(0, 0, 0), p(13, 0, 0), &spreader));
    assert!(can_move_to_pos(
        p(0, 0, 0),
        p(999, 0, 999),
        &SculkSpreader::level()
    ));
}

#[test]
fn the_neighbour_shuffle_matches_java() {
    // Collections.shuffle of the 18 non-corner offsets with java.util.Random(0), derived
    // independently from the Java shuffle rules.
    let mut random = crate::loot::random::LegacyRandom::new(0);
    let order = shuffled(&NON_CORNER_NEIGHBOURS, &mut random);
    assert_eq!(
        order,
        [
            (0, -1, -1),
            (-1, 0, -1),
            (0, 1, -1),
            (0, 0, 1),
            (-1, 1, 0),
            (-1, -1, 0),
            (1, -1, 0),
            (-1, 0, 0),
            (-1, 0, 1),
            (1, 1, 0),
            (0, 1, 1),
            (0, -1, 1),
            (1, 0, 0),
            (1, 0, 1),
            (0, 0, -1),
            (1, 0, -1),
            (0, 1, 0),
            (0, -1, 0),
        ]
    );
    // Direction.allShuffled with seed 42.
    let mut random = crate::loot::random::LegacyRandom::new(42);
    assert_eq!(
        shuffled(&Direction::ALL, &mut random),
        [
            Direction::Up,
            Direction::Down,
            Direction::West,
            Direction::East,
            Direction::South,
            Direction::North
        ]
    );
}

#[test]
fn decay_penalty_keeps_the_float_order_and_the_minimum_of_one() {
    // Level spreader: calm radius 4, outer reach 24. Values hand-derived from the float
    // formula (root narrowed to f32 before the radius is subtracted, squared ratio capped
    // at 1, charge scaled and truncated, result at least 1).
    let spreader = SculkSpreader::level();
    let origin = p(0, 0, 0);
    assert_eq!(decay_penalty(&spreader, p(0, 0, 0), origin, 1000), 20);
    assert_eq!(decay_penalty(&spreader, p(4, 0, 0), origin, 1000), 1);
    assert_eq!(decay_penalty(&spreader, p(1, 1, 0), origin, 1000), 8);
    assert_eq!(decay_penalty(&spreader, p(10, 0, 0), origin, 100), 4);
    assert_eq!(decay_penalty(&spreader, p(14, 0, 0), origin, 103), 12);
    assert_eq!(decay_penalty(&spreader, p(5, 0, 0), origin, 7), 1);
    // At and beyond the outer reach the share is capped at one: half the charge.
    assert_eq!(decay_penalty(&spreader, p(24, 0, 0), origin, 101), 50);
    assert_eq!(decay_penalty(&spreader, p(100, 0, 0), origin, 101), 50);
}

#[test]
fn movement_obstruction_tests_the_two_straight_ways_of_the_unused_axis() {
    let stone = s("stone");
    // Adjacent: always free, even into a sturdy block.
    let mut world = MemoryWorld::new();
    world.put(p(1, 0, 0), stone);
    assert!(is_movement_unobstructed(&world, p(0, 0, 0), p(1, 0, 0)));

    // dx = 0: the up and south ways are tested, east is irrelevant.
    let mut world = MemoryWorld::new();
    world.put(p(0, 1, 0), stone);
    world.put(p(0, 0, 1), stone);
    assert!(!is_movement_unobstructed(&world, p(0, 0, 0), p(0, 1, 1)));
    world.put(p(0, 0, 1), s("air"));
    assert!(is_movement_unobstructed(&world, p(0, 0, 0), p(0, 1, 1)));

    // dy = 0: the east and south ways.
    let mut world = MemoryWorld::new();
    world.put(p(1, 0, 0), stone);
    world.put(p(0, 0, 1), stone);
    assert!(!is_movement_unobstructed(&world, p(0, 0, 0), p(1, 0, 1)));
    world.put(p(0, 0, 1), s("air"));
    assert!(is_movement_unobstructed(&world, p(0, 0, 0), p(1, 0, 1)));

    // dz = 0: the east and up ways.
    let mut world = MemoryWorld::new();
    world.put(p(1, 0, 0), stone);
    world.put(p(0, 1, 0), stone);
    assert!(!is_movement_unobstructed(&world, p(0, 0, 0), p(1, 1, 0)));
    world.put(p(0, 1, 0), s("air"));
    assert!(is_movement_unobstructed(&world, p(0, 0, 0), p(1, 1, 0)));

    // A zero dz on a straight east step still picks the positive (south) second way:
    // south open and north blocked passes, the reverse does not.
    let mut world = MemoryWorld::new();
    world.put(p(1, 0, 0), stone);
    world.put(p(0, 0, -1), stone);
    assert!(is_movement_unobstructed(&world, p(0, 0, 0), p(2, 0, 0)));
    world.put(p(0, 0, 1), stone);
    assert!(!is_movement_unobstructed(&world, p(0, 0, 0), p(2, 0, 0)));
}

#[test]
fn valid_movement_keeps_the_last_candidate_and_stops_at_substrate_access() {
    use crate::loot::random::RandomSource as _;
    let spreader = SculkSpreader::level();
    let vein_down = plank_data::blocks::block("minecraft:sculk_vein")
        .unwrap()
        .state_with(&[("down", "true")])
        .unwrap();

    // Without substrate access the last qualifying neighbour in shuffled order wins.
    // Seed 0 shuffles (0,-1,-1) first and (0,-1,0) last (pinned above).
    let mut world = MemoryWorld::new();
    world.put(p(0, -1, -1), s("sculk"));
    world.put(p(0, -1, 0), s("sculk"));
    let mut random = crate::loot::random::LegacyRandom::new(0);
    let found = valid_movement_pos(&mut world, p(0, 0, 0), &mut random, p(0, 0, 0), &spreader);
    assert_eq!(found, Some(p(0, -1, 0)));
    // The shuffle draws happen before the scan: exactly its draws were consumed.
    let mut reference = crate::loot::random::LegacyRandom::new(0);
    let _ = shuffled(&NON_CORNER_NEIGHBOURS, &mut reference);
    assert_eq!(
        random.next_int_bounded(1000),
        reference.next_int_bounded(1000)
    );

    // A vein with substrate access stops the scan at once, though a later
    // neighbour would also qualify.
    let mut world = MemoryWorld::new();
    world.put(p(0, -1, -1), vein_down);
    world.put(p(0, -2, -1), s("stone"));
    world.put(p(0, -1, 0), s("sculk"));
    let mut random = crate::loot::random::LegacyRandom::new(0);
    let found = valid_movement_pos(&mut world, p(0, 0, 0), &mut random, p(0, 0, 0), &spreader);
    assert_eq!(found, Some(p(0, -1, -1)));

    // Nothing qualifies: no movement.
    let mut empty = MemoryWorld::new();
    let mut random = crate::loot::random::LegacyRandom::new(0);
    let found = valid_movement_pos(&mut empty, p(0, 0, 0), &mut random, p(0, 0, 0), &spreader);
    assert_eq!(found, None);
}

#[test]
fn a_world_generation_cursor_that_cannot_move_spends_its_charge_without_delays() {
    // The world-generation failure return comes before the decay/spread delays are
    // updated: both delays and the facings stay as they were.
    let mut world = MemoryWorld::new();
    let mut cursor = ChargeCursor::new(p(0, 0, 0), 100);
    let spreader = SculkSpreader::world_gen();
    let mut random = crate::loot::random::LegacyRandom::new(3);
    cursor.update(&mut world, p(0, 0, 0), &mut random, &spreader, false);
    assert_eq!(cursor.charge, 0);
    assert_eq!(cursor.update_delay, 0);
    assert_eq!(cursor.decay_delay, MAX_CURSOR_DECAY_DELAY);
    assert_eq!(cursor.facings, None);
    assert_eq!(cursor.pos, p(0, 0, 0));
}

#[test]
fn the_selector_candidate_is_the_forced_vibration() {
    // The selector keeps the first candidate of a tick, and only delivers it next tick.
    let mut selector = VibrationSelector::new();
    let info = VibrationInfo::new(
        crate::world::game_event::GameEvent::STEP,
        plank_types::Vec3::new(0.5, 0.5, 0.5),
        plank_types::Vec3::new(3.5, 0.5, 0.5),
        None,
        None,
    );
    selector.add_candidate(info.clone(), 4);
    assert_eq!(selector.chosen_candidate(4), None);
    assert_eq!(selector.chosen_candidate(5), Some(info));
}
