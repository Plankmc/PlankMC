//! Pool aliases (`PoolAliasBinding`, `PoolAliasLookup`): pool names a structure rebinds per
//! start. Trial chambers bind their spawner contents this way (`random_group` of `direct`
//! bindings), so two starts may draw different mobs.

use std::collections::HashMap;

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;

use crate::random::Random;
use crate::structure::types::{StructureError, structure_error};

/// One `minecraft:pool_alias_binding`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AliasBinding {
    /// `direct`: `alias` always means `target`.
    Direct { alias: String, target: String },
    /// `random`: `alias` means one of the weighted targets, drawn per start.
    Random {
        alias: String,
        targets: Vec<(String, i32)>,
    },
    /// `random_group`: one weighted group of bindings is drawn, then each of its bindings.
    RandomGroup { groups: Vec<(Vec<Self>, i32)> },
}

impl AliasBinding {
    /// Decodes a binding.
    pub(crate) fn decode(value: &Value) -> Result<Self, StructureError> {
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| structure_error("pool alias without a type"))?;
        let id = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .map(normalize)
                .ok_or_else(|| structure_error(format!("pool alias without {name}")))
        };
        match kind {
            "minecraft:direct" => Ok(Self::Direct {
                alias: id("alias")?,
                target: id("target")?,
            }),
            "minecraft:random" => Ok(Self::Random {
                alias: id("alias")?,
                targets: weighted(value.get("targets"), |data| {
                    data.as_str()
                        .map(normalize)
                        .ok_or_else(|| structure_error("pool alias target must be an id"))
                })?,
            }),
            "minecraft:random_group" => Ok(Self::RandomGroup {
                groups: weighted(value.get("groups"), |data| {
                    data.as_array()
                        .ok_or_else(|| structure_error("pool alias group must be a list"))?
                        .iter()
                        .map(Self::decode)
                        .collect()
                })?,
            }),
            other => Err(structure_error(format!(
                "unknown pool alias type '{other}'"
            ))),
        }
    }

    /// `forEachResolved(random, consumer)`.
    fn resolve(&self, random: &mut Random, out: &mut Vec<(String, String)>) {
        match self {
            Self::Direct { alias, target } => out.push((alias.clone(), target.clone())),
            Self::Random { alias, targets } => {
                if let Some(target) = pick(targets, random) {
                    out.push((alias.clone(), target.clone()));
                }
            }
            Self::RandomGroup { groups } => {
                if let Some(group) = pick(groups, random) {
                    for binding in group {
                        binding.resolve(random, out);
                    }
                }
            }
        }
    }
}

/// A weighted list (`WeightedList` codec): `[{data, weight}]`.
fn weighted<T>(
    value: Option<&Value>,
    decode: impl Fn(&Value) -> Result<T, StructureError>,
) -> Result<Vec<(T, i32)>, StructureError> {
    let list = value
        .and_then(Value::as_array)
        .filter(|list| !list.is_empty())
        .ok_or_else(|| structure_error("pool alias weighted list must be a non-empty list"))?;
    list.iter()
        .map(|entry| {
            let data = decode(
                entry
                    .get("data")
                    .ok_or_else(|| structure_error("weighted entry without data"))?,
            )?;
            let weight = entry
                .get("weight")
                .and_then(Value::as_i64)
                .and_then(|w| i32::try_from(w).ok())
                .ok_or_else(|| structure_error("weighted entry without weight"))?;
            Ok((data, weight))
        })
        .collect()
}

/// `WeightedList.getRandomOrThrow(random)`: one `nextInt(totalWeight)` draw.
fn pick<'l, T>(list: &'l [(T, i32)], random: &mut Random) -> Option<&'l T> {
    let total: i32 = list.iter().map(|(_, weight)| *weight).sum();
    if total <= 0 {
        return None;
    }
    let mut selection = random.next_int_bounded(total);
    for (data, weight) in list {
        if selection < *weight {
            return Some(data);
        }
        selection -= weight;
    }
    None
}

/// An identifier with the default namespace.
pub(crate) fn normalize(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// `PoolAliasLookup`: the pool a name stands for in one start.
#[derive(Debug, Clone, Default)]
pub(crate) struct AliasLookup {
    map: HashMap<String, String>,
}

impl AliasLookup {
    /// `PoolAliasLookup.create(bindings, pos, seed)`: every binding resolved with
    /// `RandomSource.create(seed).forkPositional().at(pos)`. No bindings, no draws.
    pub(crate) fn create(bindings: &[AliasBinding], pos: BlockPos, seed: i64) -> Self {
        if bindings.is_empty() {
            return Self::default();
        }
        let mut random = Random::legacy(seed)
            .fork_positional()
            .at(pos.x, pos.y, pos.z);
        let mut resolved = Vec::new();
        for binding in bindings {
            binding.resolve(&mut random, &mut resolved);
        }
        Self {
            map: resolved.into_iter().collect(),
        }
    }

    /// `lookup(alias)`: the bound pool, or the name itself.
    pub(crate) fn lookup<'n>(&'n self, name: &'n str) -> &'n str {
        self.map.get(name).map_or(name, String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_groups_bind_every_member() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let value: Value = serde_json::from_str(
            r#"{"type":"minecraft:random_group","groups":[
                {"data":[{"type":"minecraft:direct","alias":"a","target":"b"},
                         {"type":"minecraft:direct","alias":"c","target":"d"}],"weight":1}]}"#,
        )
        .unwrap();
        let binding = AliasBinding::decode(&value).unwrap();
        let lookup = AliasLookup::create(&[binding], BlockPos::new(0, -40, 16), 7);
        assert_eq!(lookup.lookup("minecraft:a"), "minecraft:b");
        assert_eq!(lookup.lookup("minecraft:c"), "minecraft:d");
        assert_eq!(lookup.lookup("minecraft:e"), "minecraft:e");
    }
}
