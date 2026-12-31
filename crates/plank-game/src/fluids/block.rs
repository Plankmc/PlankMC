//! The liquid blocks, water and lava (`LiquidBlock`, M9 design D19, FL §1.12), and the bucket
//! pickup of liquids and waterlogged blocks (`BucketPickup.pickupBlock`).
//!
//! * `onPlace` (every state change, not only a new block) and `neighborChanged` first run
//!   `shouldSpreadLiquid`: lava with water at one of its neighbours **up, north, south, west,
//!   east** (in that order; water below never counts) becomes obsidian when it is a source and
//!   cobblestone otherwise; lava over soul soil next to blue ice becomes basalt. Each neighbour
//!   is checked for water first, then for blue ice; the first match writes its block with
//!   flags 3 (its own updates run inside the write) and then emits level event 1501
//!   ([`lava::fizz`]). Without a conversion the cell schedules its own fluid tick with the
//!   fluid's delay (Paper's `getFlowSpeed` gives the same delay: its water-over-lava speed is
//!   hard-wired to the default 5, D2). Then a water source over soul sand or magma schedules
//!   the bubble-column check, a **block** tick typed by the water block in 20 ticks.
//! * `updateShape` schedules the fluid tick when this cell or the changed neighbour holds a
//!   source (any fluid; Paper does not patch this delay), and repeats the bubble-column check
//!   when the change came from below. The state is kept.
//! * The block tick builds the bubble column ([`bubble::update_column`]).
//! * [`pickup_block`]: a source becomes air (flags 11) and fills a bucket; a waterlogged block
//!   loses its water (flags 3, destroyed with drops when it cannot survive without it); a
//!   bubble column becomes air. Buckets and dispensers (package FK) and the sponge use it.
//!
//! Lava's random tick (fire) is M9b ([`lava::random_tick`]).

use plank_items::{ItemId, ItemStack};
use plank_types::BlockPos;

use super::hold::{self, Holder};
use super::state::{fluid_state, is_liquid_block};
use super::{WATER, bubble, flow, lava};
use crate::blocks::families::state::{default_of, get_bool, has, name, with_bool};
use crate::blocks::shape_update::ShapeUpdate;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::ticks::{self, TickPriority};
use crate::world::{BlockWorld, Direction, destroy_block, relative};

/// The delay of the bubble-column check a water source schedules over soul sand or magma.
pub const BUBBLE_COLUMN_CHECK_DELAY: i32 = 20;

/// `LiquidBlock.POSSIBLE_FLOW_DIRECTIONS` reversed: the neighbours `shouldSpreadLiquid` looks
/// at for water, in order (up, north, south, west, east).
pub const CONVERSION_ORDER: [Direction; 5] = [
    Direction::Up,
    Direction::North,
    Direction::South,
    Direction::West,
    Direction::East,
];

/// `LiquidBlock.onPlace`.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) {
    let _ = old_state;
    react(world, state, pos);
}

/// `LiquidBlock.neighborChanged`.
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    react(world, state, pos);
}

/// What `onPlace` and `neighborChanged` share: the conversions, the own fluid tick and the
/// bubble-column check.
fn react(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if should_spread_liquid(world, pos, state) {
        schedule_own_tick(world, state, pos);
    }
    if hosts_bubble_column(state) {
        let below = world.state(relative(pos, Direction::Down));
        schedule_bubble_check(world, state, pos, below);
    }
}

/// `LiquidBlock.updateShape`; the state is kept.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    if fluid_state(state).is_source() || fluid_state(update.neighbor_state).is_source() {
        schedule_own_tick(world, state, update.pos);
    }
    if update.direction == Direction::Down && hosts_bubble_column(state) {
        schedule_bubble_check(world, state, update.pos, update.neighbor_state);
    }
    state
}

/// The liquid block's scheduled block tick: a water source builds the bubble column above
/// the soul sand or magma below it.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if hosts_bubble_column(state) {
        let below = world.state(relative(pos, Direction::Down));
        bubble::update_column(world, pos, below);
    }
}

/// `BucketPickup.pickupBlock` with no user (the sponge, dispensers): see
/// [`pickup_block_as`]. Waterlogged barriers give nothing.
pub fn pickup_block(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) -> Option<ItemStack> {
    pickup_block_as(world, pos, state, false)
}

/// `BucketPickup.pickupBlock` of the block `state` at `pos`; `creative_player` is whether the
/// user is a player in creative mode (only waterlogged barriers ask). Returns the filled
/// bucket, `None` when nothing can be picked up:
///
/// * a water or lava source (`level` 0) becomes air with flags 11: a water or lava bucket;
/// * a waterlogged block gets `waterlogged = false` with flags 3 and is then destroyed with
///   drops if it cannot survive (`canSurvive` of the waterlogged state, read after the write):
///   a water bucket;
/// * a bubble column becomes air with flags 11: a water bucket ([`bubble::pickup_block`]).
///
/// Powder snow is the bucket's own case.
pub fn pickup_block_as(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    creative_player: bool,
) -> Option<ItemStack> {
    if is_liquid_block(state) {
        let fluid = fluid_state(state);
        if !fluid.is_source() {
            return None;
        }
        world.set_block_default(pos, 0, UpdateFlags::ALL_IMMEDIATE);
        return filled(if fluid.is_water() {
            "minecraft:water_bucket"
        } else {
            "minecraft:lava_bucket"
        });
    }
    if bubble::is_column(state) {
        return bubble::pickup_block(world, pos, state);
    }
    if !is_waterloggable(state) || !get_bool(state, "waterlogged") {
        return None;
    }
    if hold::holder(state) == Holder::Barrier && !creative_player {
        return None;
    }
    world.set_block_default(
        pos,
        with_bool(state, "waterlogged", false),
        UpdateFlags::ALL,
    );
    if !crate::blocks::families::can_survive(world.as_dyn(), state, pos) {
        destroy_block(world, pos, true, None, UPDATE_LIMIT);
    }
    filled("minecraft:water_bucket")
}

/// Whether the block of `state` is a `BucketPickup`: water and lava blocks, waterloggable
/// blocks, bubble columns and powder snow.
pub fn is_bucket_pickup(state: u16) -> bool {
    is_liquid_block(state)
        || bubble::is_column(state)
        || is_waterloggable(state)
        || name(state) == "minecraft:powder_snow"
}

/// A waterloggable block (`SimpleWaterloggedBlock`): it has the `waterlogged` property.
pub(crate) fn is_waterloggable(state: u16) -> bool {
    has(state, "waterlogged")
}

/// One filled bucket of the item `name`.
pub(crate) fn filled(name: &str) -> Option<ItemStack> {
    ItemId::from_name(name).map(|item| ItemStack::of(item, 1))
}

/// `shouldSpreadLiquid`: `false` when lava at `pos` turned into obsidian, cobblestone or
/// basalt (the write with flags 3, then level event 1501), or when water next to blue ice
/// turned into brittle ice (26.4; no level event); `true` otherwise.
fn should_spread_liquid(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) -> bool {
    if fluid_state(state).is_water() {
        // 26.4 only: water touching blue ice becomes brittle ice (in 26.3 it stays water
        // and schedules its tick).
        if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
            return true;
        }
        for direction in Direction::ALL {
            if !matches!(
                direction,
                Direction::North | Direction::South | Direction::East | Direction::West
            ) {
                continue;
            }
            if name(world.state(relative(pos, direction.opposite()))) == "minecraft:blue_ice" {
                if let Some(brittle) = plank_data::default_state!("minecraft:brittle_ice") {
                    world.set_block_default(pos, brittle, UpdateFlags::ALL);
                }
                return false;
            }
        }
        return true;
    }
    if !fluid_state(state).is_lava() {
        return true;
    }
    let over_soul_soil = name(world.state(relative(pos, Direction::Down))) == "minecraft:soul_soil";
    for direction in CONVERSION_ORDER {
        let neighbour = world.state(relative(pos, direction));
        let into = if fluid_state(neighbour).is_water() {
            if fluid_state(world.state(pos)).is_source() {
                "minecraft:obsidian"
            } else {
                "minecraft:cobblestone"
            }
        } else if over_soul_soil && name(neighbour) == "minecraft:blue_ice" {
            "minecraft:basalt"
        } else {
            continue;
        };
        let block = default_of(into).unwrap_or(0);
        world.set_block_default(pos, block, UpdateFlags::ALL);
        lava::fizz(world, pos);
        return false;
    }
    true
}

/// `scheduleTick(pos, fluid, getTickDelay)`: the own fluid tick of the liquid `state` at `pos`.
fn schedule_own_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let fluid = fluid_state(state).fluid;
    let delay = flow::tick_delay(world.as_dyn(), fluid);
    ticks::schedule_fluid_tick(world, pos, state, delay, TickPriority::Normal);
}

/// `shouldBubbleColumnOccupy`: the state holds a full water source (`#bubble_column_can_occupy`
/// is the water source): only a water block at level 0.
fn hosts_bubble_column(state: u16) -> bool {
    let fluid = fluid_state(state);
    fluid.fluid == WATER && fluid.is_source()
}

/// `tryScheduleBubbleBlockColumn`: over soul sand or magma, the block tick (typed by the
/// liquid block) in [`BUBBLE_COLUMN_CHECK_DELAY`].
fn schedule_bubble_check(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, below: u16) {
    if bubble::is_column_base(below) {
        ticks::schedule_block_tick(world, pos, state, BUBBLE_COLUMN_CHECK_DELAY);
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::fluids::{FLOWING_LAVA, FLOWING_WATER, LAVA};
    use crate::world::events::WorldEvent;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::TickKind;
    use crate::world::ticks::has_scheduled_tick;

    const P: BlockPos = BlockPos::new(0, 64, 0);

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn level(name: &str, level: u8) -> u16 {
        sw(name, &[("level", &level.to_string())])
    }

    fn fizzes(world: &mut MemoryWorld) -> Vec<BlockPos> {
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::LevelEvent {
                    event: 1501, pos, ..
                } => Some(pos),
                _ => None,
            })
            .collect()
    }

    fn fluid_tick(world: &MemoryWorld, pos: BlockPos, fluid: u32) -> bool {
        has_scheduled_tick(world, TickKind::Fluid, pos, fluid)
    }

    fn saved_fluid_ticks(world: &MemoryWorld, pos: BlockPos) -> Vec<(u32, i32)> {
        world
            .ticks(pos)
            .unwrap()
            .fluids
            .pack(world.game_time())
            .iter()
            .filter(|tick| tick.pos == pos)
            .map(|tick| (tick.kind, tick.delay))
            .collect()
    }

    fn water_block_tick(world: &MemoryWorld, pos: BlockPos) -> Option<i32> {
        let water = crate::world::block_id(s("water"));
        world
            .ticks(pos)
            .unwrap()
            .blocks
            .pack(world.game_time())
            .iter()
            .find(|tick| tick.pos == pos && tick.kind == water)
            .map(|tick| tick.delay)
    }

    #[test]
    fn onplace_neighbor_shape_scheduling() {
        // onPlace: every liquid schedules its own fluid with its delay.
        for (state, fluid, delay) in [
            (s("water"), WATER, 5),
            (level("water", 3), FLOWING_WATER, 5),
            (level("water", 9), FLOWING_WATER, 5),
            (s("lava"), LAVA, 30),
            (level("lava", 4), FLOWING_LAVA, 30),
        ] {
            let mut world = MemoryWorld::new();
            world.set_block_default(P, state, UpdateFlags::ALL);
            assert_eq!(saved_fluid_ticks(&world, P), [(fluid, delay)], "{state}");
        }
        // Fast lava (the nether): 10.
        let mut world = MemoryWorld::new();
        world.context().environment.fast_lava = true;
        world.set_block_default(P, s("lava"), UpdateFlags::ALL);
        assert_eq!(saved_fluid_ticks(&world, P), [(LAVA, 10)]);

        // neighborChanged: a static flowing cell (written without side effects) hears a
        // neighbour and schedules.
        let east = relative(P, Direction::East);
        let mut world = MemoryWorld::new();
        world.put(P, level("water", 2));
        world.set_block_default(east, s("stone"), UpdateFlags::ALL);
        assert!(fluid_tick(&world, P, FLOWING_WATER));

        // updateShape: only when this cell or the neighbour holds a source.
        let shape = |state: u16, neighbour: u16| ShapeUpdate {
            pos: P,
            state,
            direction: Direction::East,
            neighbor_pos: east,
            neighbor_state: neighbour,
        };
        let flowing = level("water", 2);
        let mut world = MemoryWorld::new();
        world.put(P, flowing);
        assert_eq!(
            update_shape(&mut world, &shape(flowing, s("stone"))),
            flowing
        );
        assert!(!fluid_tick(&world, P, FLOWING_WATER));
        update_shape(&mut world, &shape(flowing, s("lava")));
        assert!(
            fluid_tick(&world, P, FLOWING_WATER),
            "a lava source next door"
        );
        let mut world = MemoryWorld::new();
        world.put(P, s("water"));
        update_shape(&mut world, &shape(s("water"), s("stone")));
        assert!(fluid_tick(&world, P, WATER), "a source itself");
        // A waterlogged neighbour holds a source too.
        let mut world = MemoryWorld::new();
        world.put(P, level("lava", 2));
        let wet_slab = sw("oak_slab", &[("waterlogged", "true")]);
        update_shape(&mut world, &shape(level("lava", 2), wet_slab));
        assert!(fluid_tick(&world, P, FLOWING_LAVA));

        // The bubble-column check: a water source over soul sand or magma, a block tick typed
        // by the water block in 20; flowing water never.
        for (base, liquid, expected) in [
            ("soul_sand", s("water"), true),
            ("magma_block", s("water"), true),
            ("stone", s("water"), false),
            ("soul_sand", level("water", 1), false),
            ("soul_sand", level("water", 8), false),
            ("soul_sand", s("lava"), false),
        ] {
            let mut world = MemoryWorld::new();
            world.put(relative(P, Direction::Down), s(base));
            world.set_block_default(P, liquid, UpdateFlags::ALL);
            let expected = expected.then_some(20);
            assert_eq!(water_block_tick(&world, P), expected, "{base} {liquid}");
        }
        // ... and through `updateShape` from below (a flag-2 write: no neighbour update).
        let mut world = MemoryWorld::new();
        world.put(P, s("water"));
        let below = relative(P, Direction::Down);
        world.set_block_default(below, s("magma_block"), UpdateFlags::CLIENTS);
        assert_eq!(water_block_tick(&world, P), Some(20));
        // Not from a side.
        let mut world = MemoryWorld::new();
        world.put(P, s("water"));
        world.set_block_default(east, s("magma_block"), UpdateFlags::CLIENTS);
        assert_eq!(water_block_tick(&world, P), None);
    }

    #[test]
    fn conversion_order_up_n_s_w_e_with_1501() {
        let water = s("water");
        // Water at any of up, north, south, west, east converts; a source makes obsidian, a
        // flowing cell cobblestone; the write comes first, then the fizz; no fluid tick.
        for direction in CONVERSION_ORDER {
            for (lava, into) in [(s("lava"), "obsidian"), (level("lava", 2), "cobblestone")] {
                let mut world = MemoryWorld::new();
                world.put(relative(P, direction), water);
                world.set_block_default(P, lava, UpdateFlags::ALL);
                assert_eq!(world.state(P), s(into), "{direction:?}");
                assert_eq!(world.changed(), [P], "one client update: the conversion");
                assert_eq!(fizzes(&mut world), [P]);
                assert!(!fluid_tick(&world, P, LAVA) && !fluid_tick(&world, P, FLOWING_LAVA));
                // The conversion's write updated its neighbours: the water re-ticks.
                assert!(fluid_tick(&world, relative(P, direction), WATER));
            }
        }
        // Water below never converts; flowing water and water holders (waterlogged blocks,
        // kelp, seagrass) do.
        let mut world = MemoryWorld::new();
        world.put(relative(P, Direction::Down), water);
        world.set_block_default(P, s("lava"), UpdateFlags::ALL);
        assert_eq!(world.state(P), s("lava"));
        assert!(fizzes(&mut world).is_empty());
        assert!(fluid_tick(&world, P, LAVA));
        let wet_slab = sw("oak_slab", &[("waterlogged", "true")]);
        for holder in [level("water", 5), s("kelp"), s("seagrass"), wet_slab] {
            let mut world = MemoryWorld::new();
            world.put(relative(P, Direction::West), holder);
            world.set_block_default(P, s("lava"), UpdateFlags::ALL);
            assert_eq!(world.state(P), s("obsidian"), "{holder}");
        }
        // The neighbours are taken in order: water up beats blue ice north over soul soil, and
        // blue ice up beats water north.
        let mut world = MemoryWorld::new();
        world.put(relative(P, Direction::Down), s("soul_soil"));
        world.put(relative(P, Direction::Up), water);
        world.put(relative(P, Direction::North), s("blue_ice"));
        world.set_block_default(P, s("lava"), UpdateFlags::ALL);
        assert_eq!(world.state(P), s("obsidian"));
        let mut world = MemoryWorld::new();
        world.put(relative(P, Direction::Down), s("soul_soil"));
        world.put(relative(P, Direction::Up), s("blue_ice"));
        world.put(relative(P, Direction::North), water);
        world.set_block_default(P, s("lava"), UpdateFlags::ALL);
        assert_eq!(world.state(P), s("basalt"));
        // neighborChanged converts too: static flowing lava next to water hears a neighbour.
        let mut world = MemoryWorld::new();
        world.put(relative(P, Direction::East), water);
        world.put(P, level("lava", 4));
        world.set_block_default(relative(P, Direction::West), s("dirt"), UpdateFlags::ALL);
        assert_eq!(world.state(P), s("cobblestone"));
        assert_eq!(fizzes(&mut world), [P]);
        // Water next to lava never converts itself.
        let mut world = MemoryWorld::new();
        world.put(relative(P, Direction::North), s("lava"));
        world.set_block_default(P, water, UpdateFlags::ALL);
        assert_eq!(world.state(P), water);
    }

    #[test]
    fn basalt_on_soul_soil() {
        // Lava over soul soil next to blue ice (up or a side) becomes basalt (axis y), 1501.
        for direction in CONVERSION_ORDER {
            for lava in [s("lava"), level("lava", 6)] {
                let mut world = MemoryWorld::new();
                world.put(relative(P, Direction::Down), s("soul_soil"));
                world.put(relative(P, direction), s("blue_ice"));
                world.set_block_default(P, lava, UpdateFlags::ALL);
                assert_eq!(world.state(P), s("basalt"), "{direction:?}");
                assert_eq!(
                    crate::blocks::families::state::get(world.state(P), "axis"),
                    Some("y")
                );
                assert_eq!(fizzes(&mut world), [P]);
            }
        }
        // Not over soul soil (soul sand; blue ice below): lava stays.
        for (below, side) in [("soul_sand", "blue_ice"), ("blue_ice", "stone")] {
            let mut world = MemoryWorld::new();
            world.put(relative(P, Direction::Down), s(below));
            world.put(relative(P, Direction::North), s(side));
            world.set_block_default(P, s("lava"), UpdateFlags::ALL);
            assert_eq!(world.state(P), s("lava"));
            assert!(fizzes(&mut world).is_empty());
        }
        // 26.4: water next to blue ice becomes brittle ice (no fizz); packed ice does not.
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            for direction in [
                Direction::North,
                Direction::East,
                Direction::South,
                Direction::West,
            ] {
                let mut world = MemoryWorld::new();
                world.put(relative(P, direction), s("blue_ice"));
                world.set_block_default(P, s("water"), UpdateFlags::ALL);
                assert_eq!(world.state(P), s("brittle_ice"), "{direction:?}");
                assert!(fizzes(&mut world).is_empty());
            }
            let mut world = MemoryWorld::new();
            world.put(relative(P, Direction::North), s("packed_ice"));
            world.set_block_default(P, s("water"), UpdateFlags::ALL);
            assert_eq!(world.state(P), s("water"));
        });
        // 26.3: water beside blue ice stays water.
        let mut world = MemoryWorld::new();
        world.put(relative(P, Direction::North), s("blue_ice"));
        world.set_block_default(P, s("water"), UpdateFlags::ALL);
        assert_eq!(world.state(P), s("water"));
        // Packed ice is not blue ice.
        let mut world = MemoryWorld::new();
        world.put(relative(P, Direction::Down), s("soul_soil"));
        world.put(relative(P, Direction::North), s("packed_ice"));
        world.set_block_default(P, s("lava"), UpdateFlags::ALL);
        assert_eq!(world.state(P), s("lava"));
    }

    #[test]
    fn pickup_sources_waterlogged_and_columns() {
        let name_of = |stack: Option<ItemStack>| stack.map(|s| s.item().name());
        // Sources: air with flags 11 and a bucket; flowing cells nothing.
        let mut world = MemoryWorld::new();
        world.put(P, s("water"));
        assert_eq!(
            name_of(pickup_block(&mut world, P, s("water"))),
            Some("minecraft:water_bucket")
        );
        assert_eq!(world.state(P), 0);
        world.put(P, s("lava"));
        assert_eq!(
            name_of(pickup_block(&mut world, P, s("lava"))),
            Some("minecraft:lava_bucket")
        );
        world.put(P, level("water", 1));
        assert_eq!(pickup_block(&mut world, P, level("water", 1)), None);
        assert_eq!(world.state(P), level("water", 1));
        // A waterlogged slab dries (flags 3); a dry one gives nothing.
        let wet = sw("oak_slab", &[("waterlogged", "true")]);
        let dry = sw("oak_slab", &[("waterlogged", "false")]);
        world.put(P, wet);
        assert_eq!(
            name_of(pickup_block(&mut world, P, wet)),
            Some("minecraft:water_bucket")
        );
        assert_eq!(world.state(P), dry);
        assert_eq!(pickup_block(&mut world, P, dry), None);
        // A waterlogged barrier only for a creative player.
        let barrier = sw("barrier", &[("waterlogged", "true")]);
        world.put(P, barrier);
        assert_eq!(pickup_block(&mut world, P, barrier), None);
        assert!(pickup_block_as(&mut world, P, barrier, true).is_some());
        // A waterlogged sea pickle with no support is destroyed after drying, with drops.
        let pickle = sw("sea_pickle", &[("waterlogged", "true"), ("pickles", "1")]);
        world.put(P, pickle);
        world.context().events.drain();
        assert!(pickup_block(&mut world, P, pickle).is_some());
        assert_eq!(world.state(P), 0);
        let events: Vec<WorldEvent> = world.context().events.drain().collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, WorldEvent::DropResources { pos, .. } if *pos == P))
        );
        // A bubble column: air and a water bucket.
        world.put(P, s("bubble_column"));
        assert_eq!(
            name_of(pickup_block(&mut world, P, s("bubble_column"))),
            Some("minecraft:water_bucket")
        );
        assert_eq!(world.state(P), 0);
        // Stone is no bucket pickup.
        assert_eq!(pickup_block(&mut world, P, s("stone")), None);
        assert!(is_bucket_pickup(s("powder_snow")) && !is_bucket_pickup(s("stone")));
    }
}
