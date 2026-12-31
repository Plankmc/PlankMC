//! Blocks and block states.
//!
//! A *block state* is identified by a global `u16` id. Each block owns a contiguous range of
//! state ids; within it, states are ordered as the cartesian product of the block's property
//! values with properties sorted by name and the last property varying fastest (verified by
//! `cargo xtask extract-data`).
//!
//! [`BLOCKS`] is ordered by first state id, which is also the order of the `minecraft:block`
//! registry: the index of a block in [`BLOCKS`] ([`block_index`]) is its registry network id,
//! the id block tags refer to.

use std::sync::OnceLock;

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

/// The result of [`Block::state_with_lenient`]: the state vanilla's codec would produce, and
/// whether every given property was applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LenientState {
    /// The resulting state id.
    pub state: u16,
    /// `false` when at least one property name was unknown to the block or one value was not
    /// allowed (those were ignored). Vanilla ignores them silently; callers may log.
    pub all_applied: bool,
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
        self.state_from_indices(&indices)
    }

    /// `state` with property `name` set to `value` (`trySetValue`), without allocating:
    /// `state` itself when the block has no such property or value.
    pub fn with_property(&self, state: u16, name: &str, value: &str) -> u16 {
        let Some(offset) = state
            .checked_sub(self.first_state)
            .map(usize::from)
            .filter(|offset| *offset < self.state_count())
        else {
            return state;
        };
        let mut rest = offset;
        let mut stride = 1usize;
        let mut found = None;
        for property in self.properties.iter().rev() {
            let index = rest % property.values.len();
            rest /= property.values.len();
            if property.name == name {
                found = Some((property, index, stride));
            }
            stride *= property.values.len();
        }
        let Some((property, index, stride)) = found else {
            return state;
        };
        let Some(new_index) = property.values.iter().position(|v| *v == value) else {
            return state;
        };
        let offset = offset - index * stride + new_index * stride;
        u16::try_from(usize::from(self.first_state) + offset).unwrap_or(state)
    }

    /// The value of property `name` of `state`, without allocating:
    /// [`Block::property_values`]'s answer for one property.
    pub fn property_of(&self, state: u16, name: &str) -> Option<&'static str> {
        let mut rest = usize::from(state.checked_sub(self.first_state)?);
        if rest >= self.state_count() {
            return None;
        }
        let mut found = None;
        for property in self.properties.iter().rev() {
            let index = rest % property.values.len();
            rest /= property.values.len();
            if property.name == name {
                found = Some(property.values[index]);
            }
        }
        found
    }

    /// The state vanilla's block-state codec reads from saved `{id, properties}` data
    /// (`StateDefinition.propertiesCodec`, V `StateDefinition.java:56-67,133-141`): every
    /// property starts at its default-state value; a known property with an allowed value takes
    /// that value; unknown property names and values that are not allowed are ignored, keeping
    /// the default. It never fails, so a saved chunk with an odd property still loads like it
    /// does in vanilla (R14).
    pub fn state_with_lenient<'a>(
        &self,
        properties: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> LenientState {
        let Some(mut indices) = self.value_indices(self.default_state) else {
            return LenientState {
                state: self.default_state,
                all_applied: false,
            };
        };
        let mut all_applied = true;
        for (name, value) in properties {
            // A property of the canonical table that the running version lacks (26.3) is
            // unknown here, like a name the block never had.
            let applied = property_in_version(self, name).and_then(|property| {
                let p = self
                    .properties
                    .iter()
                    .position(|q| q.name == property.name)?;
                indices[p] = property.values.iter().position(|v| *v == value)?;
                Some(())
            });
            all_applied &= applied.is_some();
        }
        LenientState {
            state: self
                .state_from_indices(&indices)
                .unwrap_or(self.default_state),
            all_applied,
        }
    }

    /// Every property of `state` with its value, in property (name) order, as the chunk codec
    /// writes them. `None` if the state does not belong to this block.
    pub fn property_values(&self, state: u16) -> Option<Vec<(&'static str, &'static str)>> {
        let indices = self.value_indices(state)?;
        Some(
            self.properties
                .iter()
                .zip(indices)
                .map(|(property, index)| (property.name, property.values[index]))
                .collect(),
        )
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

    /// The state id for one value index per property (the inverse of
    /// [`Block::value_indices`]).
    fn state_from_indices(&self, indices: &[usize]) -> Option<u16> {
        let mut offset = 0usize;
        for (property, index) in self.properties.iter().zip(indices) {
            offset = offset * property.values.len() + index;
        }
        u16::try_from(usize::from(self.first_state) + offset).ok()
    }
}

#[rustfmt::skip]
#[path = "generated/blocks.rs"]
mod generated;

pub use generated::{BLOCKS, STATE_COUNT};

/// One slot per possible state id (`u16`, so 65,536): the per-state tables are indexed by the
/// whole id space, so their hot lookups have no bounds check.
pub const STATE_SLOTS: usize = 65_536;

/// A heap array of `N` copies of `value`, without building it on the stack first.
fn boxed_array<T: Copy + Default, const N: usize>(value: T) -> Box<[T; N]> {
    match vec![value; N].into_boxed_slice().try_into() {
        Ok(array) => array,
        Err(_) => unreachable!("the vector has N entries"),
    }
}

/// Looks up a block by identifier, e.g. `minecraft:stone`.
pub fn block(name: &str) -> Option<&'static Block> {
    generated::BLOCKS_BY_NAME
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| &BLOCKS[usize::from(generated::BLOCKS_BY_NAME[i].1)])
}

/// The index in [`BLOCKS`] of the block owning `state`, which equals its `minecraft:block`
/// registry id (block tags list these ids). `None` for ids past the last state.
pub fn block_index(state: u16) -> Option<usize> {
    let index = *state_table().get(usize::from(state))?;
    (index != NO_BLOCK).then_some(usize::from(index))
}

/// The marker of a state id owned by no block in [`state_table`].
const NO_BLOCK: u16 = u16::MAX;

/// The block index of every state id (a dense table built once, so [`block_index`] is one
/// load instead of a binary search; the hottest lookup of the block and entity rules).
fn state_table() -> &'static [u16; STATE_SLOTS] {
    static TABLE: OnceLock<Box<[u16; STATE_SLOTS]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = boxed_array(NO_BLOCK);
        for (index, block) in BLOCKS.iter().enumerate() {
            let first = usize::from(block.first_state);
            let index = u16::try_from(index).unwrap_or(NO_BLOCK);
            table[first..first + block.state_count()].fill(index);
        }
        table
    })
}

/// The block owning state id `state`.
pub fn block_of_state(state: u16) -> Option<&'static Block> {
    block_index(state).map(|index| &BLOCKS[index])
}

/// The value of property `name` in `state`, e.g. `property_of(state, "facing")`. `None` if the
/// state is unknown or its block has no such property.
pub fn property_of(state: u16, name: &str) -> Option<&'static str> {
    block_of_state(state)?.property_of(state, name)
}

/// The default state id of the block named `name`.
pub fn default_state(name: &str) -> Option<u16> {
    block(name).map(|b| b.default_state)
}

/// [`default_state`] of a name fixed in the code, looked up once per call site. The canonical
/// table does not depend on the running version, so the value kept is the same whichever
/// version asked first. The name must be a constant.
#[macro_export]
macro_rules! default_state {
    ($name:expr $(,)?) => {{
        const NAME: &str = $name;
        static FOUND: ::std::sync::OnceLock<Option<u16>> = ::std::sync::OnceLock::new();
        *FOUND.get_or_init(|| $crate::blocks::default_state(NAME))
    }};
}

/// [`block`] of a name fixed in the code, looked up once per call site (see
/// [`default_state!`](crate::default_state)).
#[macro_export]
macro_rules! block {
    ($name:expr $(,)?) => {{
        const NAME: &str = $name;
        static FOUND: ::std::sync::OnceLock<Option<&'static $crate::blocks::Block>> =
            ::std::sync::OnceLock::new();
        *FOUND.get_or_init(|| $crate::blocks::block(NAME))
    }};
}

/// Properties 26.4 added to a block 26.3 already has, as `(block, property)` from a
/// comparison of `data/26.3/blocks.json` and `data/26.4/blocks.json`: the canonical table is
/// 26.4's, so a 26.3 session must not know them (none went the other way).
pub const PROPERTIES_ONLY_26_4: &[(&str, &str)] = &[("minecraft:jukebox", "playlist_mode")];

/// The block `name` when the running version has it: the canonical 26.4 registry without
/// the blocks 26.4 added (the block registry translation's `only_26_4`) in a 26.3 session.
pub fn block_in_version(name: &str) -> Option<&'static Block> {
    let block = block(name)?;
    if crate::game_data::current() != crate::GameVersion::V26_3 {
        return Some(block);
    }
    let translation = crate::translation::registry("minecraft:block")?;
    let index = u32::try_from(block_index(block.first_state)?).ok()?;
    translation.has_26_3(index).then_some(block)
}

/// The index and property of `name` in `block` when the running version has it: one scan of
/// the block's properties, and a 26.3 session does not know the properties 26.4 added
/// ([`PROPERTIES_ONLY_26_4`]).
pub fn property_index_in_version(block: &Block, name: &str) -> Option<(usize, &'static Property)> {
    let (index, property) = block
        .properties
        .iter()
        .enumerate()
        .find(|(_, p)| p.name == name)?;
    if crate::game_data::current() == crate::GameVersion::V26_3
        && PROPERTIES_ONLY_26_4.contains(&(block.name, name))
    {
        return None;
    }
    Some((index, property))
}

/// The property `name` of `block` when the running version has it (see
/// [`property_index_in_version`]).
pub fn property_in_version(block: &Block, name: &str) -> Option<&'static Property> {
    property_index_in_version(block, name).map(|(_, property)| property)
}

/// The `(name, value)` properties of `state` as the running version writes them: in a 26.3
/// session the properties 26.4 added are left out (26.3's state is the canonical one with
/// them at their default).
pub fn property_values_in_version(state: u16) -> Vec<(&'static str, &'static str)> {
    let Some(block) = block_of_state(state) else {
        return Vec::new();
    };
    block
        .property_values(state)
        .unwrap_or_default()
        .into_iter()
        .filter(|(name, _)| property_in_version(block, name).is_some())
        .collect()
}

/// Whether a state is one of the air blocks (`air`, `cave_air`, `void_air`).
pub fn is_air(state: u16) -> bool {
    air_flags()[usize::from(state)] != 0
}

/// One flag per state id: [`is_air`] of it, built once from the air block list.
fn air_flags() -> &'static [u8; STATE_SLOTS] {
    static FLAGS: OnceLock<Box<[u8; STATE_SLOTS]>> = OnceLock::new();
    FLAGS.get_or_init(|| {
        let air = ["minecraft:air", "minecraft:cave_air", "minecraft:void_air"]
            .map(|name| block(name).and_then(|b| block_index(b.first_state)));
        let mut flags = boxed_array(0u8);
        for (state, flag) in flags.iter_mut().enumerate() {
            let index = block_index(u16::try_from(state).unwrap_or(u16::MAX));
            *flag = u8::from(index.is_some() && air.contains(&index));
        }
        flags
    })
}

/// Whether a state's fluid state is not empty: water, lava, bubble columns, always-submerged
/// plants (kelp, seagrass) and any block with `waterlogged=true`.
///
/// This mirrors vanilla's `BlockState.getFluidState().isEmpty()` for vanilla blocks; the data
/// generator does not export fluid states, so the rule is encoded here and covered by tests.
pub fn has_fluid(state: u16) -> bool {
    fluid_flags()[usize::from(state)] != 0
}

/// One flag per state id: [`has_fluid_state`] of it, built once.
fn fluid_flags() -> &'static [u8; STATE_SLOTS] {
    static FLAGS: OnceLock<Box<[u8; STATE_SLOTS]>> = OnceLock::new();
    FLAGS.get_or_init(|| {
        let mut flags = boxed_array(0u8);
        for (state, flag) in flags.iter_mut().enumerate() {
            *flag = u8::from(has_fluid_state(u16::try_from(state).unwrap_or(u16::MAX)));
        }
        flags
    })
}

/// [`has_fluid`] state by state, the definition the dense table is built from.
fn has_fluid_state(state: u16) -> bool {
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
    property_of(state, "waterlogged") == Some("true")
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

    /// A property 26.4 added to a block 26.3 has is unknown to a 26.3 session (and a block
    /// 26.4 added is not in its registry), in reading and in writing.
    #[test]
    fn a_property_of_the_other_version_is_unknown() {
        let jukebox = block("minecraft:jukebox").unwrap();
        crate::game_data::with_version(crate::GameVersion::V26_4, || {
            assert!(block_in_version("minecraft:brittle_ice").is_some());
            assert!(property_in_version(jukebox, "playlist_mode").is_some());
            let lenient = jukebox.state_with_lenient([("playlist_mode", "true")]);
            assert!(lenient.all_applied);
            assert_eq!(property_of(lenient.state, "playlist_mode"), Some("true"));
            assert_eq!(property_values_in_version(lenient.state).len(), 2);
        });
        crate::game_data::with_version(crate::GameVersion::V26_3, || {
            assert!(block_in_version("minecraft:brittle_ice").is_none());
            assert!(block_in_version("minecraft:jukebox").is_some());
            assert!(property_in_version(jukebox, "playlist_mode").is_none());
            let lenient = jukebox.state_with_lenient([("playlist_mode", "true")]);
            assert!(!lenient.all_applied);
            // Ignored: the canonical default stays.
            assert_eq!(property_of(lenient.state, "playlist_mode"), Some("false"));
            assert_eq!(property_values_in_version(lenient.state).len(), 1);
        });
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
        let past_the_end = u16::try_from(STATE_COUNT).unwrap();
        assert!(block_of_state(past_the_end).is_none());
        assert!(block_index(past_the_end).is_none());
        assert!(block_index(u16::MAX).is_none());
    }

    #[test]
    fn block_order_matches_the_block_registry() {
        // Block tags carry `minecraft:block` registry ids; `block_index` must produce them.
        let registry = crate::registry::static_registry("minecraft:block").unwrap();
        assert_eq!(registry.len(), BLOCKS.len());
        for (index, block) in BLOCKS.iter().enumerate() {
            assert_eq!(registry.entries[index], block.name, "registry id {index}");
            assert_eq!(block_index(block.first_state), Some(index));
            let last = block.first_state + u16::try_from(block.state_count() - 1).unwrap();
            assert_eq!(block_index(last), Some(index));
        }
        assert_eq!(block_index(0), Some(0));
        assert_eq!(block_index(1), Some(1));
    }

    #[test]
    fn lenient_states_apply_known_properties_only() {
        let chest = block("minecraft:chest").unwrap();
        let exact = chest.state_with_lenient([("type", "left"), ("waterlogged", "true")]);
        assert_eq!(
            exact,
            LenientState {
                state: 5545,
                all_applied: true
            }
        );
        // No properties at all: the default state, nothing ignored.
        assert_eq!(
            chest.state_with_lenient(std::iter::empty()),
            LenientState {
                state: chest.default_state,
                all_applied: true
            }
        );
        // An unknown name is ignored; the other properties still apply.
        let unknown = chest.state_with_lenient([("colour", "red"), ("type", "left")]);
        assert!(!unknown.all_applied);
        assert_eq!(Some(unknown.state), chest.state_with(&[("type", "left")]));
        // A value that is not allowed keeps the default for that property only.
        let invalid = chest.state_with_lenient([("facing", "up"), ("type", "right")]);
        assert!(!invalid.all_applied);
        assert_eq!(property_of(invalid.state, "facing"), Some("north"));
        assert_eq!(property_of(invalid.state, "type"), Some("right"));
        // Blocks without properties ignore whatever is given.
        let stone = block("minecraft:stone").unwrap();
        let ignored = stone.state_with_lenient([("snowy", "true")]);
        assert_eq!(ignored.state, stone.default_state);
        assert!(!ignored.all_applied);
    }

    #[test]
    fn property_lookups() {
        let grass = block("minecraft:grass_block").unwrap();
        assert_eq!(property_of(8, "snowy"), Some("true"));
        assert_eq!(property_of(9, "snowy"), Some("false"));
        assert_eq!(property_of(9, "facing"), None);
        assert_eq!(property_of(1, "snowy"), None);
        assert_eq!(property_of(u16::MAX, "snowy"), None);
        assert_eq!(grass.property_values(8), Some(vec![("snowy", "true")]));
        assert_eq!(grass.property_values(1), None);
        assert_eq!(
            block("minecraft:stone").unwrap().property_values(1),
            Some(Vec::new())
        );

        let chest = block("minecraft:chest").unwrap();
        assert_eq!(
            chest.property_values(5545),
            Some(vec![
                ("facing", "north"),
                ("type", "left"),
                ("waterlogged", "true")
            ])
        );
        // Every state round-trips through its property values.
        for block in [grass, chest, block("minecraft:trial_spawner").unwrap()] {
            for offset in 0..block.state_count() {
                let state = block.first_state + u16::try_from(offset).unwrap();
                let values = block.property_values(state).unwrap();
                let back = block.state_with_lenient(values.iter().copied());
                assert_eq!(
                    back,
                    LenientState {
                        state,
                        all_applied: true
                    }
                );
                for (name, value) in values {
                    assert_eq!(property_of(state, name), Some(value));
                }
            }
        }
    }

    /// The non-allocating property helpers answer like the vector-based ones.
    #[test]
    fn property_helpers_agree_with_the_allocating_forms() {
        for block in BLOCKS {
            for offset in 0..block.state_count() {
                let state = block.first_state + u16::try_from(offset).unwrap();
                let values = block.property_values(state).unwrap();
                for (name, value) in &values {
                    assert_eq!(block.property_of(state, name), Some(*value));
                    assert_eq!(block.with_property(state, name, value), state);
                }
                assert_eq!(block.with_property(state, "not_a_property", "x"), state);
                let Some((name, _)) = values.first() else {
                    continue;
                };
                assert_eq!(block.with_property(state, name, "not_a_value"), state);
                let allowed = block.properties.iter().find(|p| p.name == *name).unwrap();
                for value in allowed.values {
                    let overrides: Vec<(&str, &str)> = values
                        .iter()
                        .map(|(n, v)| if n == name { (*n, *value) } else { (*n, *v) })
                        .collect();
                    assert_eq!(
                        block.with_property(state, name, value),
                        block.state_with(&overrides).unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn trial_spawner_state_is_readable() {
        // The update-tag rule for trial spawners depends on this property (R43).
        let spawner = block("minecraft:trial_spawner").unwrap();
        let active = spawner
            .state_with(&[("trial_spawner_state", "active")])
            .unwrap();
        assert_eq!(property_of(active, "trial_spawner_state"), Some("active"));
        assert_eq!(
            property_of(spawner.default_state, "trial_spawner_state"),
            Some("inactive")
        );
    }
}
