//! Farmland moisture (design D11, D9; package CR, GR §1.3): `FarmlandBlock.randomTick`.
//!
//! Farmland is wet when water (a source, flowing water or a waterlogged block) is in the
//! 9×2×9 box from (−4, 0, −4) to (+4, +1, +4) around it ([`is_near_water`]; Paper's search
//! over loaded chunks, so an unloaded chunk's blocks are skipped, D9) or when it rains at the
//! block above ([`is_raining_at`], D8). Wet farmland below moisture 7 is set to 7; dry farmland
//! loses one moisture level; dry farmland at 0 turns into dirt (`setBlockAndUpdate`) unless the
//! block above is in `#maintains_farmland`. Moisture writes use flags 2. Paper's
//! `tick-rates.wet-farmland` and `tick-rates.dry-farmland` are 1 (D2): no random tick is
//! skipped. Entities standing on farmland that turns into dirt are pushed up
//! ([`crate::entity::push_up`], M10 design D40).
//!
//! Dirt paths share the reaction but do not tick randomly; the scheduled tick that turns both
//! into dirt under a solid block is the families' ([`crate::blocks::families`]).

use plank_types::BlockPos;

use crate::blocks::families::state::{self, get_int, in_static_tag, with_int};
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;
use crate::world::weather::is_raining_at;
use crate::world::{BlockWorld, Direction, relative};

/// The moisture of wet farmland (`FarmlandBlock.MAX_MOISTURE`).
pub const MAX_MOISTURE: i32 = 7;
/// The horizontal reach of the water search.
const WATER_REACH: i32 = 4;
/// The block farmland reverts to.
const BASE: &str = "minecraft:dirt";

/// The random tick of farmland (dirt paths, which share the reaction, ignore it); see the
/// module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = random;
    if state::name(state) != "minecraft:farmland" {
        return;
    }
    let moisture = get_int(state, "moisture").unwrap_or(0);
    let wet = is_near_water(world.as_dyn(), pos)
        || is_raining_at(world.as_dyn(), relative(pos, Direction::Up));
    if wet {
        if moisture < MAX_MOISTURE {
            let moist = with_int(state, "moisture", MAX_MOISTURE);
            world.set_block_default(pos, moist, UpdateFlags::CLIENTS);
        }
    } else if moisture > 0 {
        let drier = with_int(state, "moisture", moisture - 1);
        world.set_block_default(pos, drier, UpdateFlags::CLIENTS);
    } else if !maintained(world.as_dyn(), pos)
        && let Some(dirt) = plank_data::default_state!(BASE)
    {
        let dirt = crate::entity::push_up::push_entities_up(world, state, dirt, pos);
        world.set_block_default(pos, dirt, UpdateFlags::ALL);
        // `turnToBaseBlock(null, ...)`: BLOCK_CHANGE with the dirt state, no source.
        crate::world::game_event::post_game_event(
            world,
            crate::world::game_event::GameEvent::BLOCK_CHANGE,
            crate::world::game_event::block_center(pos),
            &crate::world::game_event::GameEventContext::of_state(dirt),
        );
    }
}

/// `FarmlandBlock.isNearWater` as Paper searches it: water in the box from (−4, 0, −4) to
/// (+4, +1, +4) around `pos`, skipping blocks of chunks that are not loaded (D9).
pub fn is_near_water(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    (-WATER_REACH..=WATER_REACH).any(|dz| {
        (-WATER_REACH..=WATER_REACH).any(|dx| {
            (0..=1).any(|dy| {
                world
                    .state_if_loaded(BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz))
                    .is_some_and(state::is_water)
            })
        })
    })
}

/// `FarmlandBlock.shouldMaintainFarmland`: the block above is in `#maintains_farmland`.
fn maintained(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    in_static_tag(
        world.state(relative(pos, Direction::Up)),
        "minecraft:maintains_farmland",
    )
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};
    use plank_types::ChunkPos;

    use super::*;
    use crate::environment::climate;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// The farmland's position (chunk-local 8, 8: the biome zoom reads only this chunk).
    const F: BlockPos = p(8, 64, 8);

    fn farmland(moisture: i32) -> u16 {
        with_int(s("farmland"), "moisture", moisture)
    }

    fn tick(world: &mut MemoryWorld) {
        let state = world.state(F);
        random_tick(world, state, F, &mut SimpleRandom::new(0));
    }

    /// Moisture after one random tick from `moisture`, with `water` (if any) put first.
    fn after(world: &mut MemoryWorld, moisture: i32) -> u16 {
        world.put(F, farmland(moisture));
        tick(world);
        world.state(F)
    }

    /// Water anywhere in the 9×2×9 box (a source, flowing water, a waterlogged block) wets
    /// the farmland, outside it nothing does; rain at the block above wets it; water in a
    /// chunk that is not loaded is skipped.
    #[test]
    fn farmland_wet_by_box_or_rain() {
        let water = s("water");
        let flowing = block("minecraft:water")
            .unwrap()
            .state_with(&[("level", "3")])
            .unwrap();
        let waterlogged = block("minecraft:oak_slab")
            .unwrap()
            .state_with(&[("waterlogged", "true")])
            .unwrap();
        // (offset, block, wets).
        let cases = [
            ((4, 0, 4), water, true),
            ((-4, 1, -4), water, true),
            ((0, 1, 4), flowing, true),
            ((-3, 0, 2), waterlogged, true),
            ((5, 0, 0), water, false),
            ((0, 0, -5), water, false),
            ((0, 2, 0), water, false),
            ((2, -1, 2), water, false),
        ];
        for ((dx, dy, dz), wet_block, wets) in cases {
            let mut world = MemoryWorld::new();
            let at = p(F.x + dx, F.y + dy, F.z + dz);
            world.put(at, wet_block);
            let expected = if wets { farmland(7) } else { farmland(2) };
            assert_eq!(after(&mut world, 3), expected, "{dx} {dy} {dz}");
            assert_eq!(is_near_water(&world, F), wets, "{dx} {dy} {dz}");
        }

        // Rain in plains at the block above (sky light 15, nothing above).
        let mut world = MemoryWorld::new();
        world.fill_biome(climate::biome_id("minecraft:plains").unwrap());
        world.put(F, farmland(0));
        world.context().environment.raining = true;
        assert_eq!(after(&mut world, 0), farmland(7));
        // A crop above does not stop the rain; a roof does.
        world.put(relative(F, Direction::Up), s("wheat"));
        assert_eq!(after(&mut world, 5), farmland(7));
        world.put(p(F.x, F.y + 5, F.z), s("stone"));
        assert_eq!(after(&mut world, 5), farmland(4));
        world.put(p(F.x, F.y + 5, F.z), 0);
        // In a biome without rain (the default, badlands) nothing wets it.
        let mut world = MemoryWorld::new();
        world.context().environment.raining = true;
        assert_eq!(after(&mut world, 5), farmland(4));

        // Water in the neighbouring chunk counts while it is loaded, not once unloaded.
        let mut world = MemoryWorld::new();
        let edge = p(14, 64, 8);
        world.put(p(18, 64, 8), water);
        world.put(edge, farmland(3));
        assert!(is_near_water(&world, edge));
        world.unload(ChunkPos::new(1, 0));
        assert!(!is_near_water(&world, edge));
        random_tick(&mut world, farmland(3), edge, &mut SimpleRandom::new(0));
        assert_eq!(world.state(edge), farmland(2));
    }

    /// `FarmlandBlock.turnToBaseBlock` posts `BLOCK_CHANGE` with the dirt state (the random
    /// tick has no source entity).
    #[test]
    fn farmland_to_dirt_posts_the_block_change_vibration() {
        use crate::world::game_event::GameEvent;

        let mut world = MemoryWorld::new();
        world.put(F, farmland(0));
        world.listen(F, 16);
        tick(&mut world);
        assert_eq!(world.state(F), s("dirt"));
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].context.affected_state, Some(s("dirt")));
        assert!(posts[0].context.source.is_none());
    }

    /// Dry farmland loses one moisture level a tick (flags 2); at 0 it turns into dirt
    /// (flags 3) unless a crop, stem or fence gate above maintains it. Dirt paths never
    /// change.
    #[test]
    fn farmland_dries_then_dirt_unless_maintained() {
        let mut world = MemoryWorld::new();
        world.put(F, farmland(7));
        for moisture in (0..7).rev() {
            tick(&mut world);
            assert_eq!(world.state(F), farmland(moisture));
        }
        assert_eq!(world.changed(), [F; 7]);
        tick(&mut world);
        assert_eq!(world.state(F), s("dirt"));
        assert_eq!(world.changed().len(), 8);

        for (above, kept) in [
            ("wheat", true),
            ("pumpkin_stem", true),
            ("attached_melon_stem", true),
            ("torchflower", true),
            ("oak_fence_gate", true),
            ("moving_piston", true),
            ("short_grass", false),
            ("sweet_berry_bush", false),
            ("air", false),
        ] {
            let mut world = MemoryWorld::new();
            world.put(relative(F, Direction::Up), s(above));
            let expected = if kept { farmland(0) } else { s("dirt") };
            assert_eq!(after(&mut world, 0), expected, "{above}");
        }

        // Wet farmland at 7 is left alone (no write); a dirt path ignores the random tick.
        let mut world = MemoryWorld::new();
        world.put(p(F.x + 1, F.y, F.z), s("water"));
        assert_eq!(after(&mut world, 7), farmland(7));
        assert!(world.changed().is_empty());
        let mut world = MemoryWorld::new();
        world.put(F, s("dirt_path"));
        tick(&mut world);
        assert_eq!(world.state(F), s("dirt_path"));
    }
}
