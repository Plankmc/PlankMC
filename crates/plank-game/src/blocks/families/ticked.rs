//! The bodies of the block ticks M7 already schedules (M9 design D14, TK §5.1), routed from
//! [`crate::blocks::reactor::Reactor`]:
//!
//! * leaves recompute `distance` and set it with flags 3 (`setBlockAndUpdate`), so a distance
//!   change spreads one ring of leaves per tick; decay is M9b;
//! * sugar cane, cactus and chorus plants and flowers that can no longer survive are destroyed
//!   with drops (`destroyBlock(pos, true)`); a cactus flower has no tick of its own (it goes
//!   at once in its shape update);
//! * farmland that cannot survive, and a dirt path whatever is above it, turn into dirt with
//!   flags 3, pushing entities up ([`crate::entity::push_up`], M10 design D40);
//! * scaffolding recomputes `distance` and `bottom`: a new distance of 7 destroys it with
//!   drops, unless it already was 7: then it falls as a falling block (M10 design D17); any
//!   other change is set with flags 3;
//! * falling blocks (sand, gravel, concrete powder, anvils, dragon eggs, suspicious sand and
//!   gravel) fall when the block below is free and they are not below `min_y`
//!   ([`crate::blocks::falling::start_falling`], M10 design D17).

use plank_types::BlockPos;

use super::state::{self, get_int};
use super::{Family, family, plants, tier2_chorus, tier2_scaffolding, tier2_stalks, tier2_tilled};
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::{BlockWorld, Direction, destroy_block, relative};

/// The block farmland and dirt paths turn into.
const DIRT: &str = "minecraft:dirt";

/// `LeavesBlock.tick`: the leaves take one more than the nearest neighbour's distance
/// (`setBlockAndUpdate`; an unchanged state writes nothing).
pub fn leaves(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let updated = plants::with_updated_distance(world.as_dyn(), state, pos);
    world.set_block_default(pos, updated, UpdateFlags::ALL);
}

/// The tick of sugar cane and cactus: destroyed with drops when they cannot survive. A cactus
/// flower's tick does nothing (vanilla gives it none).
pub fn stalk(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if matches!(family(state), Family::SugarCane | Family::Cactus)
        && !tier2_stalks::can_survive(world.as_dyn(), state, pos)
    {
        destroy_block(world, pos, true, None, UPDATE_LIMIT);
    }
}

/// The tick of chorus plants and flowers: destroyed with drops when they cannot survive
/// (growth is M9b).
pub fn chorus(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if !tier2_chorus::can_survive(world.as_dyn(), state, pos) {
        destroy_block(world, pos, true, None, UPDATE_LIMIT);
    }
}

/// The tick of farmland (dirt when it cannot survive) and dirt paths (dirt whatever is above:
/// only a block they cannot survive under schedules their tick).
pub fn tilled(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let farmland = state::name(state) == "minecraft:farmland";
    if farmland && tier2_tilled::can_survive(world.as_dyn(), state, pos) {
        return;
    }
    turn_to_dirt(world, pos);
}

/// `FarmlandBlock.turnToDirt`: dirt with flags 3, entities standing on the block pushed up
/// first ([`crate::entity::push_up`], M10 design D40).
fn turn_to_dirt(world: &mut dyn BlockWorld, pos: BlockPos) {
    if let Some(dirt) = plank_data::default_state!(DIRT) {
        let old = world.state(pos);
        let dirt = crate::entity::push_up::push_entities_up(world, old, dirt, pos);
        world.set_block_default(pos, dirt, UpdateFlags::ALL);
        // `turnToBaseBlock(null, ...)`: BLOCK_CHANGE with the new state, no source.
        crate::world::game_event::post_game_event(
            world,
            crate::world::game_event::GameEvent::BLOCK_CHANGE,
            crate::world::game_event::block_center(pos),
            &crate::world::game_event::GameEventContext::of_state(dirt),
        );
    }
}

/// `ScaffoldingBlock.tick`: `distance` and `bottom` recomputed. A distance of 7 destroys a
/// scaffolding that had a smaller one (with drops) and makes one that already had 7 fall as a
/// falling block with the recomputed state (M10 design D17); any other change is set with
/// flags 3.
pub fn scaffolding(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let updated = tier2_scaffolding::recomputed(world.as_dyn(), state, pos);
    if get_int(updated, "distance") == Some(tier2_scaffolding::MAX_DISTANCE) {
        if get_int(state, "distance") == Some(tier2_scaffolding::MAX_DISTANCE) {
            crate::entity::falling_block::fall(world, pos, updated);
        } else {
            destroy_block(world, pos, true, None, UPDATE_LIMIT);
        }
    } else if updated != state {
        world.set_block_default(pos, updated, UpdateFlags::ALL);
    }
}

/// `FallingBlock.tick` of sand, gravel, concrete powder, anvils, dragon eggs and suspicious
/// sand and gravel: a brushable block first runs its brushing reset
/// ([`crate::block_entity::brushable::check_reset`]); when the block below is free
/// (`isFree`) and the block is not below `min_y`, it falls
/// ([`crate::blocks::falling::start_falling`]: the hole, then the entity; anvils hurt,
/// brushable blocks never drop).
pub fn falling(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    // `BrushableBlock.tick`: the brushing reset runs before the fall check.
    if crate::block_entity::brushable::is_brushable(state) {
        crate::block_entity::brushable::check_reset(world, pos);
    }
    let below = world.state(relative(pos, Direction::Down));
    if crate::blocks::falling::is_free(below) && pos.y >= world.min_y() {
        crate::blocks::falling::start_falling(world, state, pos);
    }
}

#[cfg(test)]
mod tests {
    //! Tick by tick on [`MemoryWorld::step`], against hand-derived vanilla expectations.

    use plank_data::blocks::{block, default_state};
    use plank_types::BlockPos;

    use super::super::state::{get_bool, get_int, name};
    use crate::world::events::WorldEvent;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::{TickKind, TickPriority, has_scheduled_tick, schedule_tick};
    use crate::world::{BlockWorld, block_id};

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn schedule(world: &mut MemoryWorld, pos: BlockPos, delay: i32) {
        let block = block_id(world.state(pos));
        assert!(schedule_tick(
            world,
            TickKind::Block,
            pos,
            block,
            delay,
            TickPriority::Normal,
        ));
    }

    /// The level events 2001 and drops of `destroyBlock(pos, true)`, in order, for each
    /// position with the state it had.
    fn destroyed(world: &mut MemoryWorld) -> Vec<(BlockPos, u16)> {
        let events: Vec<WorldEvent> = world.context().events.drain().collect();
        let mut out = Vec::new();
        let mut events = events.into_iter();
        while let Some(event) = events.next() {
            if let WorldEvent::LevelEvent {
                event: 2001,
                pos,
                data,
                ..
            } = event
            {
                let state = u16::try_from(data).unwrap();
                // Not the neighbours: later breaks of the column have changed them since.
                assert!(
                    matches!(
                        events.next(),
                        Some(WorldEvent::DropResources {
                            pos: at,
                            state: dropped,
                            block_entity: None,
                            breaker: None,
                            around: _,
                        }) if at == pos && dropped == state
                    ),
                    "the drops follow the break at {pos}"
                );
                out.push((pos, state));
            }
        }
        out
    }

    fn leaves(distance: i32) -> u16 {
        sw(
            "oak_leaves",
            &[
                ("distance", &distance.to_string()),
                ("persistent", "false"),
                ("waterlogged", "false"),
            ],
        )
    }

    fn distances(world: &MemoryWorld, from: i32, to: i32) -> Vec<i32> {
        (from..=to)
            .map(|x| get_int(world.state(p(x, 64, 0)), "distance").unwrap_or(-1))
            .collect()
    }

    /// D14: leaves set their recomputed distance with flags 3, so after a log goes the change
    /// walks one leaf further each tick and bounces back until every leaf has 7.
    #[test]
    fn leaves_one_ring_per_tick() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 64, 0), s("oak_log"));
        for x in 1..=4 {
            world.put(p(x, 64, 0), leaves(x));
        }
        // The log goes: the leaf beside it schedules its tick (shape update from the west).
        assert!(world.set_block_default(p(0, 64, 0), 0, UpdateFlags::ALL));
        assert!(has_scheduled_tick(
            &world,
            TickKind::Block,
            p(1, 64, 0),
            block_id(leaves(1))
        ));
        let expected = [
            [3, 2, 3, 4],
            [3, 4, 3, 4],
            [5, 4, 5, 4],
            [5, 6, 5, 6],
            [7, 6, 7, 6],
            [7, 7, 7, 7],
            [7, 7, 7, 7],
        ];
        for (step, row) in expected.iter().enumerate() {
            world.step(1);
            assert_eq!(distances(&world, 1, 4), row, "after step {}", step + 1);
        }
        // Nothing is left to run, and the leaves were never destroyed (decay is M9b).
        for x in 1..=4 {
            assert!(!has_scheduled_tick(
                &world,
                TickKind::Block,
                p(x, 64, 0),
                block_id(leaves(1))
            ));
            assert_eq!(name(world.state(p(x, 64, 0))), "minecraft:oak_leaves");
        }
        assert!(destroyed(&mut world).is_empty());
    }

    /// A leaf next to a log keeps distance 1: its tick writes nothing.
    #[test]
    fn leaves_next_to_a_log_stay() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 64, 0), s("oak_log"));
        world.put(p(1, 64, 0), leaves(1));
        schedule(&mut world, p(1, 64, 0), 1);
        world.step(1);
        assert_eq!(world.state(p(1, 64, 0)), leaves(1));
        assert!(world.changed().is_empty());
    }

    /// D14: sugar cane, cactus and chorus that lose their support are destroyed with drops by
    /// their tick, one block per tick up a column; a cactus flower's tick does nothing.
    #[test]
    fn cane_cactus_chorus_destroyed_without_support() {
        // Sugar cane on dirt beside frosted ice (`#supports_sugar_cane_adjacently`), two tall.
        let mut world = MemoryWorld::new();
        world.put(p(0, 64, 0), s("dirt"));
        world.put(p(1, 64, 0), s("frosted_ice"));
        world.put(p(0, 65, 0), s("sugar_cane"));
        world.put(p(0, 66, 0), s("sugar_cane"));
        assert!(world.set_block_default(p(0, 64, 0), 0, UpdateFlags::ALL));
        assert!(destroyed(&mut world).is_empty());
        world.step(1);
        assert_eq!(destroyed(&mut world), [(p(0, 65, 0), s("sugar_cane"))]);
        assert_eq!(world.state(p(0, 66, 0)), s("sugar_cane"));
        world.step(1);
        assert_eq!(destroyed(&mut world), [(p(0, 66, 0), s("sugar_cane"))]);
        assert_eq!(world.state(p(0, 66, 0)), 0);

        // Cactus on sand: a stone set beside it breaks it at the next tick, then the one above.
        let mut world = MemoryWorld::new();
        world.put(p(0, 64, 0), s("sand"));
        world.put(p(0, 65, 0), s("cactus"));
        world.put(p(0, 66, 0), s("cactus"));
        assert!(world.set_block_default(p(1, 65, 0), s("stone"), UpdateFlags::ALL));
        world.step(1);
        assert_eq!(destroyed(&mut world), [(p(0, 65, 0), s("cactus"))]);
        world.step(1);
        assert_eq!(destroyed(&mut world), [(p(0, 66, 0), s("cactus"))]);
        assert_eq!(world.state(p(0, 64, 0)), s("sand"));

        // A chorus plant on end stone with a flower on top: the end stone goes.
        let mut world = MemoryWorld::new();
        world.put(p(0, 64, 0), s("end_stone"));
        world.put(p(0, 65, 0), s("chorus_plant"));
        world.put(p(0, 66, 0), s("chorus_flower"));
        assert!(world.set_block_default(p(0, 64, 0), 0, UpdateFlags::ALL));
        world.step(1);
        assert_eq!(destroyed(&mut world), [(p(0, 65, 0), s("chorus_plant"))]);
        world.step(1);
        assert_eq!(destroyed(&mut world), [(p(0, 66, 0), s("chorus_flower"))]);

        // A surviving cactus and a cactus flower: their ticks do nothing.
        let mut world = MemoryWorld::new();
        world.put(p(0, 64, 0), s("sand"));
        world.put(p(0, 65, 0), s("cactus"));
        world.put(p(5, 64, 5), s("cactus_flower"));
        schedule(&mut world, p(0, 65, 0), 1);
        schedule(&mut world, p(5, 64, 5), 1);
        world.step(1);
        assert_eq!(world.state(p(0, 65, 0)), s("cactus"));
        assert_eq!(world.state(p(5, 64, 5)), s("cactus_flower"));
        assert!(world.changed().is_empty());
    }

    /// D14: a solid block on farmland or a dirt path turns it into dirt at the next tick; a
    /// tick that finds farmland able to survive leaves it, a path's tick always reverts it.
    #[test]
    fn farmland_and_path_to_dirt() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 64, 0), s("farmland"));
        world.put(p(3, 64, 0), s("dirt_path"));
        assert!(world.set_block_default(p(0, 65, 0), s("stone"), UpdateFlags::ALL));
        assert!(world.set_block_default(p(3, 65, 0), s("stone"), UpdateFlags::ALL));
        assert_eq!(world.state(p(0, 64, 0)), s("farmland"));
        world.step(1);
        assert_eq!(world.state(p(0, 64, 0)), s("dirt"));
        assert_eq!(world.state(p(3, 64, 0)), s("dirt"));
        // Turning to dirt is a plain block change, not a break.
        assert!(destroyed(&mut world).is_empty());

        // Nothing above: farmland stays, a path still reverts.
        let mut world = MemoryWorld::new();
        world.put(p(0, 64, 0), s("farmland"));
        world.put(p(3, 64, 0), s("dirt_path"));
        schedule(&mut world, p(0, 64, 0), 1);
        schedule(&mut world, p(3, 64, 0), 1);
        world.step(1);
        assert_eq!(world.state(p(0, 64, 0)), s("farmland"));
        assert_eq!(world.state(p(3, 64, 0)), s("dirt"));
    }

    fn scaffold(distance: i32, bottom: bool) -> u16 {
        sw(
            "scaffolding",
            &[
                ("distance", &distance.to_string()),
                ("bottom", if bottom { "true" } else { "false" }),
                ("waterlogged", "false"),
            ],
        )
    }

    fn scaffold_at(world: &MemoryWorld, pos: BlockPos) -> Option<(i32, bool)> {
        let state = world.state(pos);
        (name(state) == "minecraft:scaffolding").then(|| {
            (
                get_int(state, "distance").unwrap(),
                get_bool(state, "bottom"),
            )
        })
    }

    /// D14: scaffolding recomputes distance and bottom; an arm that loses its support climbs
    /// to 7 one tick at a time and is destroyed with drops.
    #[test]
    fn scaffolding_recompute() {
        // A wrong distance and bottom on a sturdy block are corrected (flags 3).
        let mut world = MemoryWorld::new();
        world.put(p(0, 64, 0), s("stone"));
        world.put(p(0, 65, 0), scaffold(3, true));
        schedule(&mut world, p(0, 65, 0), 1);
        world.step(1);
        assert_eq!(scaffold_at(&world, p(0, 65, 0)), Some((0, false)));
        assert_eq!(world.changed(), [p(0, 65, 0)]);

        // A floating scaffolding already at 7 falls (M10 D17; `scaffolding_distance_7_falls`
        // in the falling block tests follows it).

        // An arm: S0 on stone, S1 beside it. The stone goes; S0 and S1 take turns, each tick
        // the one that changed last runs first (its own `onPlace` tick was scheduled before
        // the one its shape update gave the other) and finds nothing to change.
        let mut world = MemoryWorld::new();
        let (s0, s1) = (p(0, 65, 0), p(1, 65, 0));
        world.put(p(0, 64, 0), s("stone"));
        world.put(s0, scaffold(0, false));
        world.put(s1, scaffold(1, true));
        assert!(world.set_block_default(p(0, 64, 0), 0, UpdateFlags::ALL));
        let expected = [
            ((2, true), (1, true)),
            ((2, true), (3, true)),
            ((4, true), (3, true)),
            ((4, true), (5, true)),
            ((6, true), (5, true)),
        ];
        for (step, (a, b)) in expected.iter().enumerate() {
            world.step(1);
            assert_eq!(
                (scaffold_at(&world, s0), scaffold_at(&world, s1)),
                (Some(*a), Some(*b)),
                "after step {}",
                step + 1
            );
        }
        assert!(destroyed(&mut world).is_empty());
        // Step 6: S1 would reach 7 (it had 5): destroyed with drops. Step 7: S0 follows.
        world.step(1);
        assert_eq!(destroyed(&mut world), [(s1, scaffold(5, true))]);
        assert_eq!(scaffold_at(&world, s0), Some((6, true)));
        world.step(1);
        assert_eq!(destroyed(&mut world), [(s0, scaffold(6, true))]);
        assert_eq!(world.state(s0), 0);
    }
}
