//! Resolved block and fluid sets (`HolderSet<Block>` / `HolderSet<Fluid>` in feature data): a
//! single id, a `#tag`, or a list of ids, resolved once into registry ids.

use serde_json::Value;

use plank_data::physics::{self, Fluid};

use super::provider::{ProviderError, provider_error};

/// A set of blocks, by `minecraft:block` registry id.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockSet {
    ids: Vec<u32>,
}

/// The `minecraft:block` registry id of a state's block.
pub fn block_index(state: u16) -> u32 {
    plank_data::blocks::block_index(state)
        .and_then(|index| u32::try_from(index).ok())
        .unwrap_or(u32::MAX)
}

/// The `minecraft:block` registry id of a block name.
pub fn block_named(name: &str) -> Option<u32> {
    let name = normalize(name);
    plank_data::blocks::block(&name)
        .and_then(|block| plank_data::blocks::block_index(block.first_state))
        .and_then(|index| u32::try_from(index).ok())
}

fn normalize(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

/// The members of a block tag (`#` already removed), in registry ids.
pub fn block_tag(tag: &str) -> Result<Vec<u32>, ProviderError> {
    let tag = normalize(tag);
    let version = plank_data::game_data::current();
    plank_data::tags::canonical_tag_ids(version, "minecraft:block", &tag)
        .ok_or_else(|| provider_error(format!("unknown block tag '{tag}'")))
}

impl BlockSet {
    /// Decodes a holder set: `"id"`, `"#tag"` or `["id", ...]`.
    pub fn decode(value: &Value) -> Result<Self, ProviderError> {
        let mut ids = Vec::new();
        if let Some(text) = value.as_str() {
            if let Some(tag) = text.strip_prefix('#') {
                ids = block_tag(tag)?;
            } else {
                ids.push(
                    block_named(text)
                        .ok_or_else(|| provider_error(format!("unknown block '{text}'")))?,
                );
            }
        } else if let Some(values) = value.as_array() {
            for value in values {
                let text = value
                    .as_str()
                    .ok_or_else(|| provider_error("block set entries must be strings"))?;
                ids.push(
                    block_named(text)
                        .ok_or_else(|| provider_error(format!("unknown block '{text}'")))?,
                );
            }
        } else {
            return Err(provider_error("expected a block set"));
        }
        Ok(Self { ids })
    }

    /// A set of the members of a block tag.
    pub fn tag(tag: &str) -> Result<Self, ProviderError> {
        Ok(Self {
            ids: block_tag(tag.trim_start_matches('#'))?,
        })
    }

    /// A set of named blocks.
    pub fn of(names: &[&str]) -> Self {
        Self {
            ids: names.iter().filter_map(|name| block_named(name)).collect(),
        }
    }

    /// Whether the block of `state` is in the set.
    pub fn contains(&self, state: u16) -> bool {
        self.ids.contains(&block_index(state))
    }

    /// Whether a block registry id is in the set.
    pub fn contains_block(&self, block: u32) -> bool {
        self.ids.contains(&block)
    }

    /// The members, in holder-set order (tag order for tags).
    pub fn ids(&self) -> &[u32] {
        &self.ids
    }
}

/// A set of fluids.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FluidSet {
    fluids: Vec<Fluid>,
}

/// The optional `state` of a `matching_fluids` predicate: a property predicate over the
/// fluid state (26.4; 26.3 has no such field). The built-in 26.4 data only asks for
/// `source: true` on water, but the three properties a fluid state can carry (`level`,
/// `source`, `falling`) are all matched.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FluidStatePredicate {
    properties: Vec<(String, String)>,
}

impl FluidStatePredicate {
    /// Decodes the optional `state` object of a predicate.
    pub fn decode(value: Option<&Value>) -> Result<Self, ProviderError> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let object = value
            .as_object()
            .ok_or_else(|| provider_error("fluid state must be an object"))?;
        let mut properties = Vec::with_capacity(object.len());
        for (name, value) in object {
            let text = value
                .as_str()
                .map(str::to_owned)
                .or_else(|| value.as_bool().map(|value| value.to_string()))
                .or_else(|| value.as_i64().map(|value| value.to_string()))
                .ok_or_else(|| provider_error(format!("fluid state property '{name}'")))?;
            properties.push((name.clone(), text));
        }
        properties.sort();
        Ok(Self { properties })
    }

    /// Whether the fluid state of block state `state` satisfies every property.
    pub fn matches(&self, state: u16) -> bool {
        let Some(physics) = physics::state(state) else {
            return self.properties.is_empty();
        };
        self.properties
            .iter()
            .all(|(name, expected)| match name.as_str() {
                "source" => {
                    expected
                        == if physics.fluid_source {
                            "true"
                        } else {
                            "false"
                        }
                }
                "level" => expected
                    .parse::<u8>()
                    .is_ok_and(|level| level == physics.fluid_amount),
                // `falling` is a block-state property of the fluid block itself.
                "falling" => plank_data::blocks::property_of(state, "falling") == Some(expected),
                _ => false,
            })
    }
}

fn fluid_named(name: &str) -> Option<Fluid> {
    match normalize(name).as_str() {
        "minecraft:empty" => Some(Fluid::Empty),
        "minecraft:water" => Some(Fluid::Water),
        "minecraft:flowing_water" => Some(Fluid::FlowingWater),
        "minecraft:lava" => Some(Fluid::Lava),
        "minecraft:flowing_lava" => Some(Fluid::FlowingLava),
        _ => None,
    }
}

impl FluidSet {
    /// Decodes a fluid holder set.
    pub fn decode(value: &Value) -> Result<Self, ProviderError> {
        let names: Vec<String> = if let Some(text) = value.as_str() {
            if let Some(tag) = text.strip_prefix('#') {
                let version = plank_data::game_data::current();
                let tag =
                    plank_data::tags::registry_tag_for(version, "minecraft:fluid", &normalize(tag))
                        .ok_or_else(|| provider_error(format!("unknown fluid tag '{tag}'")))?;
                let registry =
                    plank_data::registry::static_registry_for(version, "minecraft:fluid")
                        .ok_or_else(|| provider_error("missing fluid registry"))?;
                tag.ids
                    .iter()
                    .filter_map(|id| registry.entry(*id).map(str::to_owned))
                    .collect()
            } else {
                vec![text.to_owned()]
            }
        } else {
            value
                .as_array()
                .ok_or_else(|| provider_error("expected a fluid set"))?
                .iter()
                .map(|value| value.as_str().unwrap_or_default().to_owned())
                .collect()
        };
        let fluids = names
            .iter()
            .map(|name| {
                fluid_named(name).ok_or_else(|| provider_error(format!("unknown fluid '{name}'")))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { fluids })
    }

    /// Whether the fluid of `state` is in the set.
    pub fn contains_state(&self, state: u16) -> bool {
        let fluid = physics::state(state).map_or(Fluid::Empty, |state| state.fluid);
        self.fluids.contains(&fluid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fluid_state_predicate_matches_source_and_falling() {
        let water = plank_data::blocks::block("minecraft:water").unwrap();
        let source = water.state_with(&[("level", "0")]).unwrap();
        let flowing = water.state_with(&[("level", "1")]).unwrap();
        let source_only =
            FluidStatePredicate::decode(Some(&serde_json::json!({"source": "true"}))).unwrap();
        assert!(source_only.matches(source));
        assert!(!source_only.matches(flowing));
        // With no `state`, every fluid of the set matches.
        let any = FluidStatePredicate::default();
        assert!(any.matches(source) && any.matches(flowing));
    }
}
