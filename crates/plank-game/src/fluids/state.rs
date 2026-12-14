//! The fluid state of a block state (M9 design D18, FL §1.1): never stored, derived from the
//! block state.
//!
//! * water and lava blocks (`LiquidBlock`, property `level` 0–15): level 0 is the source,
//!   levels 1–7 flowing fluid of amount `8 − level`, and levels 8–15 all the same falling
//!   flowing fluid of amount 8 (`LiquidBlock.getFluidState` clamps the level to 8);
//! * waterlogged blocks, kelp, kelp plants, seagrass, tall seagrass and bubble columns: a water
//!   source;
//! * every other state: no fluid.
//!
//! The type and amount come from the data probe; `falling` is a water or lava block with
//! `level` ≥ 8 (the probe does not report it, and no other block can fall). The way back is
//! [`FluidState::legacy_block`] (`createLegacyBlock`), which is also what a removed block leaves
//! behind ([`crate::world::fluid_block`]): levels 9–15 come back as 8.
//!
//! Heights (`FlowingFluid.getHeight`, FL §1.1) and `canBeReplacedWith` (FL §1.10) live here
//! too: the first decides lava's re-tick delay and whether water may overwrite lava, the second
//! which fluid a flow may replace.

use std::sync::OnceLock;

use plank_data::physics::Fluid;
use plank_types::BlockPos;

use super::{EMPTY, LAVA, WATER};
use crate::world::{BlockWorld, Direction, relative};

/// `FluidState.AMOUNT_FULL`: the amount of a source and of a falling fluid.
pub const AMOUNT_FULL: u8 = 8;

/// The height lava must reach before water may replace it (`LavaFluid.canBeReplacedWith`:
/// `getHeight ≥ 0.44444445F`, i.e. an amount of at least 4 or lava above).
pub const LAVA_REPLACEABLE_HEIGHT: f32 = 4.0 / 9.0;

/// A fluid state (`FluidState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FluidState {
    /// The `minecraft:fluid` registry id ([`EMPTY`] for none).
    pub fluid: u32,
    /// The amount, 1–8 (8 for a source), 0 for no fluid.
    pub amount: u8,
    /// `falling`.
    pub falling: bool,
}

impl FluidState {
    /// No fluid (`Fluids.EMPTY.defaultFluidState()`).
    pub const NONE: FluidState = FluidState {
        fluid: EMPTY,
        amount: 0,
        falling: false,
    };

    /// `getSource(false)` of the fluid `fluid` (either id of water or lava).
    pub const fn source(fluid: u32) -> Self {
        Self {
            fluid: source_of(fluid),
            amount: AMOUNT_FULL,
            falling: false,
        }
    }

    /// `getFlowing(amount, falling)` of the fluid `fluid` (either id of water or lava).
    pub const fn flowing(fluid: u32, amount: u8, falling: bool) -> Self {
        Self {
            fluid: flowing_of(fluid),
            amount,
            falling,
        }
    }

    /// Whether there is no fluid.
    pub fn is_empty(self) -> bool {
        self.fluid == EMPTY
    }

    /// Whether this is a source (`isSource`): a full, non-falling fluid. 26.4 has one water and
    /// one lava fluid, so the level (not the id) tells a source from a flowing state.
    pub fn is_source(self) -> bool {
        !self.is_empty() && self.amount == AMOUNT_FULL && !self.falling
    }

    /// `is(FluidTags.WATER)`: water, source or flowing.
    pub fn is_water(self) -> bool {
        is_water_type(self.fluid)
    }

    /// `is(FluidTags.LAVA)`: lava, source or flowing.
    pub fn is_lava(self) -> bool {
        is_lava_type(self.fluid)
    }

    /// `getType().isSame(fluid)`: both water or both lava (never for no fluid).
    pub fn is_same(self, fluid: u32) -> bool {
        same_fluid(self.fluid, fluid)
    }

    /// `getOwnHeight`: `amount / 9` (0 for no fluid).
    pub fn own_height(self) -> f32 {
        if self.is_empty() {
            return 0.0;
        }
        f32::from(self.amount) / 9.0
    }

    /// `getHeight(level, pos)`: 1 when the block above holds the same fluid, otherwise
    /// [`FluidState::own_height`] (0 for no fluid).
    pub fn height(self, world: &dyn BlockWorld, pos: BlockPos) -> f32 {
        if self.is_empty() {
            return 0.0;
        }
        let above = fluid_state(world.state(relative(pos, Direction::Up)));
        if self.is_same(above.fluid) {
            1.0
        } else {
            self.own_height()
        }
    }

    /// `FlowingFluid.getLegacyLevel`: 0 for a source, otherwise `8 − min(amount, 8)`, plus 8
    /// when falling.
    pub fn legacy_level(self) -> u8 {
        if self.is_source() {
            return 0;
        }
        AMOUNT_FULL - self.amount.min(AMOUNT_FULL) + if self.falling { 8 } else { 0 }
    }

    /// `createLegacyBlock`: the water or lava block at [`FluidState::legacy_level`], air for no
    /// fluid.
    pub fn legacy_block(self) -> u16 {
        let level = usize::from(self.legacy_level().min(15));
        let liquids = liquids();
        if self.is_water() {
            liquids.water[level]
        } else if self.is_lava() {
            liquids.lava[level]
        } else {
            0
        }
    }

    /// `canBeReplacedWith(level, pos, fluid, direction)` of this fluid at `pos`: whether a flow
    /// of `fluid` travelling in `direction` may replace it (FL §1.10). No fluid always may;
    /// water only from above and by something that is not water; lava only by water, and only
    /// when at least [`LAVA_REPLACEABLE_HEIGHT`] high.
    pub fn can_be_replaced_with(
        self,
        world: &dyn BlockWorld,
        pos: BlockPos,
        fluid: u32,
        direction: Direction,
    ) -> bool {
        if self.is_water() {
            direction == Direction::Down && !is_water_type(fluid)
        } else if self.is_lava() {
            self.height(world, pos) >= LAVA_REPLACEABLE_HEIGHT && is_water_type(fluid)
        } else {
            true
        }
    }
}

/// The source id of `fluid`'s kind (`getSource()`): [`WATER`] or [`LAVA`], [`EMPTY`] otherwise.
pub const fn source_of(fluid: u32) -> u32 {
    match fluid {
        WATER => WATER,
        LAVA => LAVA,
        _ => EMPTY,
    }
}

/// The flowing id of `fluid`'s kind (`getFlowing()`): 26.4 has one id per kind, and the level
/// of the fluid state says whether it flows ([`FluidState::legacy_level`]).
pub const fn flowing_of(fluid: u32) -> u32 {
    source_of(fluid)
}

/// `Fluid.isSame`: water and flowing water are the same fluid, as are lava and flowing lava.
pub fn same_fluid(a: u32, b: u32) -> bool {
    a != EMPTY && source_of(a) == source_of(b)
}

/// Whether the `minecraft:fluid` id is in `#minecraft:water`.
pub fn is_water_type(fluid: u32) -> bool {
    fluid == WATER
}

/// Whether the `minecraft:fluid` id is in `#minecraft:lava`.
pub fn is_lava_type(fluid: u32) -> bool {
    fluid == LAVA
}

/// The `minecraft:fluid` id of the fluid in `state` ([`EMPTY`] for none or an unknown state).
pub fn fluid_type(state: u16) -> u32 {
    match plank_data::physics::state(state).map(|p| p.fluid) {
        // 26.4 has one id per kind; a 26.3 probe entry of a flowing state is the same fluid.
        Some(Fluid::Water | Fluid::FlowingWater) => WATER,
        Some(Fluid::Lava | Fluid::FlowingLava) => LAVA,
        Some(Fluid::Empty) | None => EMPTY,
    }
}

/// `getFluidState()` of `state` (see the module documentation).
pub fn fluid_state(state: u16) -> FluidState {
    let fluid = fluid_type(state);
    if fluid == EMPTY {
        return FluidState::NONE;
    }
    let amount = plank_data::physics::state(state).map_or(0, |p| p.fluid_amount);
    FluidState {
        fluid,
        amount,
        falling: liquids().is_falling(state),
    }
}

/// The fluid state at `pos` (`level.getFluidState(pos)`).
pub fn fluid_at(world: &dyn BlockWorld, pos: BlockPos) -> FluidState {
    fluid_state(world.state(pos))
}

/// Whether `state` is a water or lava block (`instanceof LiquidBlock`; bubble columns are
/// not).
pub fn is_liquid_block(state: u16) -> bool {
    let liquids = liquids();
    liquids.water.contains(&state) || liquids.lava.contains(&state)
}

/// The water and lava block states by level.
struct Liquids {
    water: [u16; 16],
    lava: [u16; 16],
}

impl Liquids {
    /// A water or lava block at level 8–15.
    fn is_falling(&self, state: u16) -> bool {
        self.water[8..].contains(&state) || self.lava[8..].contains(&state)
    }
}

fn liquids() -> &'static Liquids {
    static LIQUIDS: OnceLock<Liquids> = OnceLock::new();
    LIQUIDS.get_or_init(|| {
        let levels = |name: &str| {
            let block = plank_data::blocks::block(name)
                .unwrap_or_else(|| panic!("generated data has no {name}"));
            std::array::from_fn(|level| {
                block
                    .state_with(&[("level", &level.to_string())])
                    .unwrap_or_else(|| panic!("{name} has no level {level}"))
            })
        };
        Liquids {
            water: levels("minecraft:water"),
            lava: levels("minecraft:lava"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fluids::{FLOWING_LAVA, FLOWING_WATER};
    use crate::world::memory::MemoryWorld;
    use plank_data::blocks::{BLOCKS, block, default_state};

    fn level(name: &str, level: u8) -> u16 {
        block(name)
            .unwrap()
            .state_with(&[("level", &level.to_string())])
            .unwrap()
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < f32::EPSILON
    }

    #[test]
    fn fluid_types_from_the_probe() {
        let water = default_state("minecraft:water").unwrap();
        let flowing = level("minecraft:water", 3);
        assert_eq!(fluid_type(water), WATER);
        assert_eq!(fluid_type(flowing), FLOWING_WATER);
        assert_eq!(fluid_type(default_state("minecraft:lava").unwrap()), LAVA);
        assert_eq!(fluid_type(default_state("minecraft:stone").unwrap()), EMPTY);
        assert_eq!(fluid_type(default_state("minecraft:kelp").unwrap()), WATER);
        assert!(fluid_state(water).is_source());
    }

    #[test]
    fn fluid_state_every_level_and_waterloggable() {
        for (name, source, flowing) in [
            ("minecraft:water", WATER, FLOWING_WATER),
            ("minecraft:lava", LAVA, FLOWING_LAVA),
        ] {
            assert_eq!(fluid_state(level(name, 0)), FluidState::source(source));
            for l in 1..8 {
                assert_eq!(
                    fluid_state(level(name, l)),
                    FluidState::flowing(flowing, 8 - l, false),
                    "{name} level {l}"
                );
            }
            for l in 8..16 {
                assert_eq!(
                    fluid_state(level(name, l)),
                    FluidState::flowing(flowing, 8, true),
                    "{name} level {l}"
                );
            }
        }
        // Every waterloggable block: a water source when waterlogged, nothing otherwise.
        let mut waterloggable = 0;
        for b in BLOCKS {
            if !b.properties.iter().any(|p| p.name == "waterlogged") {
                continue;
            }
            waterloggable += 1;
            let wet = b.state_with(&[("waterlogged", "true")]).unwrap();
            let dry = b.state_with(&[("waterlogged", "false")]).unwrap();
            assert_eq!(fluid_state(wet), FluidState::source(WATER), "{}", b.name);
            assert_eq!(fluid_state(dry), FluidState::NONE, "{}", b.name);
        }
        assert!(waterloggable > 100, "{waterloggable}");
        // Always a water source, whatever the state.
        for name in [
            "minecraft:kelp",
            "minecraft:kelp_plant",
            "minecraft:seagrass",
            "minecraft:tall_seagrass",
            "minecraft:bubble_column",
        ] {
            let b = block(name).unwrap();
            for offset in 0..b.state_count() {
                let state = b.first_state + u16::try_from(offset).unwrap();
                assert_eq!(fluid_state(state), FluidState::source(WATER), "{name}");
            }
        }
        for name in ["minecraft:stone", "minecraft:air", "minecraft:oak_planks"] {
            assert!(
                fluid_state(default_state(name).unwrap()).is_empty(),
                "{name}"
            );
        }
    }

    #[test]
    fn legacy_level_9_to_15_is_8() {
        for name in ["minecraft:water", "minecraft:lava"] {
            for l in 0..=8 {
                let state = level(name, l);
                assert_eq!(fluid_state(state).legacy_block(), state, "{name} {l}");
                assert_eq!(crate::world::fluid_block(state), state, "{name} {l}");
            }
            for l in 9..16 {
                assert_eq!(crate::world::fluid_block(level(name, l)), level(name, 8));
            }
        }
        // What other fluid holders leave behind, and no fluid at all.
        let slab = block("minecraft:oak_slab")
            .unwrap()
            .state_with(&[("waterlogged", "true")])
            .unwrap();
        assert_eq!(crate::world::fluid_block(slab), level("minecraft:water", 0));
        assert_eq!(
            crate::world::fluid_block(default_state("minecraft:bubble_column").unwrap()),
            level("minecraft:water", 0)
        );
        assert_eq!(FluidState::NONE.legacy_block(), 0);
        assert_eq!(
            crate::world::fluid_block(default_state("minecraft:stone").unwrap()),
            0
        );
        // A non-falling flowing 8 has legacy level 0 (vanilla's formula; flow never makes one).
        assert_eq!(FluidState::flowing(WATER, 8, false).legacy_level(), 0);
        assert_eq!(FluidState::flowing(LAVA, 2, true).legacy_level(), 14);
    }

    #[test]
    fn heights_with_same_fluid_above() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let above = BlockPos::new(0, 65, 0);
        let flowing_water = fluid_state(level("minecraft:water", 3));
        assert!(near(flowing_water.own_height(), 5.0 / 9.0));
        assert!(near(flowing_water.height(&world, pos), 5.0 / 9.0));
        // Water of any kind above: full height.
        world.put(above, level("minecraft:water", 6));
        assert!(near(flowing_water.height(&world, pos), 1.0));
        let slab = block("minecraft:oak_slab")
            .unwrap()
            .state_with(&[("waterlogged", "true")])
            .unwrap();
        world.put(above, slab);
        assert!(near(flowing_water.height(&world, pos), 1.0));
        // Lava above water is not the same fluid.
        world.put(above, default_state("minecraft:lava").unwrap());
        assert!(near(flowing_water.height(&world, pos), 5.0 / 9.0));
        assert!(near(FluidState::source(WATER).own_height(), 8.0 / 9.0));
        assert!(near(FluidState::NONE.height(&world, pos), 0.0));

        // Lava may be replaced by water from 4/9 up, or with lava above.
        let lava = |amount| FluidState::flowing(LAVA, amount, false);
        world.put(above, 0);
        assert!(lava(4).can_be_replaced_with(&world, pos, FLOWING_WATER, Direction::North));
        assert!(!lava(3).can_be_replaced_with(&world, pos, WATER, Direction::Down));
        assert!(!lava(8).can_be_replaced_with(&world, pos, FLOWING_LAVA, Direction::Down));
        world.put(above, level("minecraft:lava", 5));
        assert!(lava(1).can_be_replaced_with(&world, pos, WATER, Direction::East));
        // Water only from above, by something that is not water; no fluid always.
        let water = FluidState::flowing(WATER, 3, false);
        assert!(water.can_be_replaced_with(&world, pos, FLOWING_LAVA, Direction::Down));
        assert!(!water.can_be_replaced_with(&world, pos, FLOWING_LAVA, Direction::East));
        assert!(!water.can_be_replaced_with(&world, pos, WATER, Direction::Down));
        assert!(FluidState::NONE.can_be_replaced_with(&world, pos, WATER, Direction::West));
    }

    #[test]
    fn same_fluid_pairs() {
        assert!(same_fluid(WATER, FLOWING_WATER));
        assert!(same_fluid(FLOWING_LAVA, LAVA));
        assert!(!same_fluid(WATER, LAVA));
        assert!(!same_fluid(EMPTY, EMPTY));
        assert!(is_liquid_block(level("minecraft:lava", 12)));
        assert!(!is_liquid_block(
            default_state("minecraft:bubble_column").unwrap()
        ));
    }
}
