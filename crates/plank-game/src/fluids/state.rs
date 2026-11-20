//! The fluid state of a block state (M9 design D18, FL §1.1): never stored, derived from the
//! block state (water and lava levels, waterlogged blocks, always-submerged plants, bubble
//! columns). `falling` is a water or lava block with `level` ≥ 8.
//!
//! W0 stub with simple bodies from the probe's per-state fluid (package FE completes it).

use plank_data::physics::Fluid;

use super::{EMPTY, FLOWING_LAVA, FLOWING_WATER, LAVA, WATER};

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
    /// Whether there is no fluid.
    pub fn is_empty(self) -> bool {
        self.fluid == EMPTY
    }

    /// Whether this is a source (`isSource`).
    pub fn is_source(self) -> bool {
        matches!(self.fluid, WATER | LAVA)
    }
}

/// The `minecraft:fluid` id of the fluid in `state` ([`EMPTY`] for none or an unknown state).
pub fn fluid_type(state: u16) -> u32 {
    match plank_data::physics::state(state).map(|p| p.fluid) {
        Some(Fluid::Water) => WATER,
        Some(Fluid::FlowingWater) => FLOWING_WATER,
        Some(Fluid::Lava) => LAVA,
        Some(Fluid::FlowingLava) => FLOWING_LAVA,
        Some(Fluid::Empty) | None => EMPTY,
    }
}

/// `getFluidState()` of `state`. W0 body: the type and amount from the probe; `falling` is
/// package FE's.
pub fn fluid_state(state: u16) -> FluidState {
    let Some(physics) = plank_data::physics::state(state) else {
        return FluidState::default();
    };
    FluidState {
        fluid: fluid_type(state),
        amount: physics.fluid_amount,
        falling: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::blocks::{block, default_state};

    #[test]
    fn fluid_types_from_the_probe() {
        let water = default_state("minecraft:water").unwrap();
        let flowing = block("minecraft:water")
            .unwrap()
            .state_with(&[("level", "3")])
            .unwrap();
        assert_eq!(fluid_type(water), WATER);
        assert_eq!(fluid_type(flowing), FLOWING_WATER);
        assert_eq!(fluid_type(default_state("minecraft:lava").unwrap()), LAVA);
        assert_eq!(fluid_type(default_state("minecraft:stone").unwrap()), EMPTY);
        assert_eq!(fluid_type(default_state("minecraft:kelp").unwrap()), WATER);
        assert!(fluid_state(water).is_source());
    }
}
