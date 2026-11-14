//! Blocks and block states.
//!
//! A *block state* is identified by a global `u16` id. Each block owns a contiguous range of
//! state ids; within it, states are ordered as the cartesian product of the block's property
//! values with properties sorted by name and the last property varying fastest (verified by
//! `cargo xtask extract-data`).

/// A block property, e.g. `facing` with values `north, south, west, east`.
#[derive(Debug)]
pub struct Property {
    /// Property name.
    pub name: &'static str,
    /// Allowed values, in state-id order.
    pub values: &'static [&'static str],
}

/// A block type and its state range.
#[derive(Debug)]
pub struct Block {
    /// Identifier, e.g. `minecraft:grass_block`.
    pub name: &'static str,
    /// First state id of this block.
    pub first_state: u16,
    /// The default state id.
    pub default_state: u16,
    /// Properties sorted by name.
    pub properties: &'static [Property],
}

impl Block {
    /// Number of states of this block.
    pub fn state_count(&self) -> usize {
        self.properties.iter().map(|p| p.values.len()).product()
    }

    /// The state id with the given property values (`(name, value)` pairs). Properties not
    /// mentioned keep their value from the default state. Returns `None` for unknown names or
    /// values.
    pub fn state_with(&self, overrides: &[(&str, &str)]) -> Option<u16> {
        let mut indices = self.value_indices(self.default_state)?;
        for (name, value) in overrides {
            let p = self.properties.iter().position(|p| p.name == *name)?;
            indices[p] = self.properties[p].values.iter().position(|v| v == value)?;
        }
        let mut offset = 0usize;
        for (property, index) in self.properties.iter().zip(&indices) {
            offset = offset * property.values.len() + index;
        }
        u16::try_from(usize::from(self.first_state) + offset).ok()
    }

    /// The value index of each property for `state` (which must belong to this block).
    pub fn value_indices(&self, state: u16) -> Option<Vec<usize>> {
        let mut rest = usize::from(state.checked_sub(self.first_state)?);
        if rest >= self.state_count() {
            return None;
        }
        let mut indices = vec![0; self.properties.len()];
        for (slot, property) in indices.iter_mut().zip(self.properties).rev() {
            *slot = rest % property.values.len();
            rest /= property.values.len();
        }
        Some(indices)
    }
}

#[rustfmt::skip]
#[path = "generated/blocks.rs"]
mod generated;

pub use generated::{BLOCKS, STATE_COUNT};

/// Looks up a block by identifier, e.g. `minecraft:stone`.
pub fn block(name: &str) -> Option<&'static Block> {
    generated::BLOCKS_BY_NAME
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| &BLOCKS[usize::from(generated::BLOCKS_BY_NAME[i].1)])
}

/// The block owning state id `state`.
pub fn block_of_state(state: u16) -> Option<&'static Block> {
    let index = BLOCKS
        .partition_point(|b| b.first_state <= state)
        .checked_sub(1)?;
    let block = &BLOCKS[index];
    (usize::from(state - block.first_state) < block.state_count()).then_some(block)
}

/// The default state id of the block named `name`.
pub fn default_state(name: &str) -> Option<u16> {
    block(name).map(|b| b.default_state)
}

/// Whether a state is one of the air blocks (`air`, `cave_air`, `void_air`).
pub fn is_air(state: u16) -> bool {
    block_of_state(state).is_some_and(|b| {
        matches!(
            b.name,
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    })
}

/// Whether a state's fluid state is not empty: water, lava, bubble columns, always-submerged
/// plants (kelp, seagrass) and any block with `waterlogged=true`.
///
/// This mirrors vanilla's `BlockState.getFluidState().isEmpty()` for vanilla blocks; the data
/// generator does not export fluid states, so the rule is encoded here and covered by tests.
pub fn has_fluid(state: u16) -> bool {
    let Some(block) = block_of_state(state) else {
        return false;
    };
    if matches!(
        block.name,
        "minecraft:water"
            | "minecraft:lava"
            | "minecraft:bubble_column"
            | "minecraft:kelp"
            | "minecraft:kelp_plant"
            | "minecraft:seagrass"
            | "minecraft:tall_seagrass"
    ) {
        return true;
    }
    let Some(index) = block
        .properties
        .iter()
        .position(|p| p.name == "waterlogged")
    else {
        return false;
    };
    block
        .value_indices(state)
        .is_some_and(|values| block.properties[index].values[values[index]] == "true")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fluid_detection() {
        assert!(has_fluid(default_state("minecraft:water").unwrap()));
        assert!(!has_fluid(default_state("minecraft:stone").unwrap()));
        let stairs = block("minecraft:oak_stairs").unwrap();
        assert!(has_fluid(
            stairs.state_with(&[("waterlogged", "true")]).unwrap()
        ));
        assert!(!has_fluid(
            stairs.state_with(&[("waterlogged", "false")]).unwrap()
        ));
    }

    #[test]
    fn known_state_ids() {
        // Ids from the 26.3 data generator report.
        assert_eq!(default_state("minecraft:air"), Some(0));
        let grass = block("minecraft:grass_block").unwrap();
        assert_eq!(grass.default_state, 9);
        assert_eq!(grass.state_with(&[("snowy", "true")]), Some(8));
    }

    #[test]
    fn chest_uses_name_sorted_properties() {
        // blocks.json: chest 5543 = facing=north,type=single,waterlogged=true;
        // 5545 = facing=north,type=left,waterlogged=true.
        let chest = block("minecraft:chest").unwrap();
        assert_eq!(chest.first_state, 5543);
        assert_eq!(
            chest.state_with(&[("type", "left"), ("waterlogged", "true")]),
            Some(5545)
        );
        assert_eq!(block_of_state(5545).unwrap().name, "minecraft:chest");
    }

    #[test]
    fn air_detection() {
        assert!(is_air(0));
        assert!(!is_air(default_state("minecraft:stone").unwrap()));
        assert!(is_air(default_state("minecraft:cave_air").unwrap()));
    }

    #[test]
    fn every_state_maps_back_to_its_block() {
        for block in BLOCKS {
            assert_eq!(block_of_state(block.first_state).unwrap().name, block.name);
            assert_eq!(
                block_of_state(block.default_state).unwrap().name,
                block.name
            );
        }
        assert!(block_of_state(u16::try_from(STATE_COUNT).unwrap()).is_none());
    }
}
