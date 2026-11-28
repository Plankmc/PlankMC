//! Template pools (`StructureTemplatePool`): weighted pool elements and a fallback pool,
//! decoded from the built-in `template_pool` data once per id.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;

use crate::random::Random;
use crate::structure::types::{Rotation, StructureError, structure_error};

use super::alias::normalize;
use super::element::PoolElement;

/// `Pools.EMPTY`.
pub(crate) const EMPTY_POOL: &str = "minecraft:empty";

/// One template pool.
#[derive(Debug)]
pub(crate) struct Pool {
    /// The registry id.
    pub(crate) id: String,
    /// `fallback`, a pool id.
    pub(crate) fallback: String,
    /// Each element repeated by its weight (`templates`).
    templates: Vec<Arc<PoolElement>>,
    /// `getMaxSize`, computed once.
    max_size: OnceLock<i32>,
}

impl Pool {
    /// Decodes the pool `id` from its JSON.
    fn decode(id: &str, value: &Value) -> Result<Self, StructureError> {
        let fallback = value
            .get("fallback")
            .and_then(Value::as_str)
            .map(normalize)
            .ok_or_else(|| structure_error(format!("pool {id} without fallback")))?;
        let entries = value
            .get("elements")
            .and_then(Value::as_array)
            .ok_or_else(|| structure_error(format!("pool {id} without elements")))?;
        let mut templates = Vec::new();
        for entry in entries {
            let element = Arc::new(PoolElement::decode(
                entry
                    .get("element")
                    .ok_or_else(|| structure_error(format!("pool {id}: entry without element")))?,
            )?);
            let weight = entry
                .get("weight")
                .and_then(Value::as_i64)
                .ok_or_else(|| structure_error(format!("pool {id}: entry without weight")))?;
            for _ in 0..weight {
                templates.push(Arc::clone(&element));
            }
        }
        Ok(Self {
            id: id.to_owned(),
            fallback,
            templates,
            max_size: OnceLock::new(),
        })
    }

    /// `size()`: the number of weighted entries.
    pub(crate) fn size(&self) -> usize {
        self.templates.len()
    }

    /// `getRandomTemplate(random)`: one `nextInt(size)` draw; `None` (the empty element) for
    /// an empty pool, without a draw.
    pub(crate) fn random_template(&self, random: &mut Random) -> Option<Arc<PoolElement>> {
        if self.templates.is_empty() {
            return None;
        }
        let count = i32::try_from(self.templates.len()).unwrap_or(i32::MAX);
        let index = usize::try_from(random.next_int_bounded(count)).unwrap_or(0);
        Some(Arc::clone(&self.templates[index]))
    }

    /// `getShuffledTemplates(random)`: a shuffled copy of the weighted entries.
    pub(crate) fn shuffled_templates(&self, random: &mut Random) -> Vec<Arc<PoolElement>> {
        let mut copy = self.templates.clone();
        crate::structure::shuffle(&mut copy, random);
        copy
    }

    /// `getMaxSize()`: the largest Y span of the non-empty elements at the origin, unrotated.
    pub(crate) fn max_size(&self) -> i32 {
        *self.max_size.get_or_init(|| {
            self.templates
                .iter()
                .filter(|element| !element.is_empty())
                .map(|element| {
                    element
                        .bounding_box(BlockPos::new(0, 0, 0), Rotation::None)
                        .y_span()
                })
                .max()
                .unwrap_or(0)
        })
    }
}

/// The pool `id` (`Registry.get`), decoded once; `None` when no such pool exists (or its data
/// does not decode, which the data tests rule out).
pub(crate) fn pool(id: &str) -> Option<Arc<Pool>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<Pool>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache.lock().ok().and_then(|map| map.get(id).cloned()) {
        return found;
    }
    let decoded = plank_data::worldgen::template_pool(id)
        .and_then(|source| serde_json::from_str::<Value>(source).ok())
        .and_then(|value| Pool::decode(id, &value).ok())
        .map(Arc::new);
    if let Ok(mut map) = cache.lock() {
        map.insert(id.to_owned(), decoded.clone());
    }
    decoded
}

/// Decodes the pool `id`, reporting why it fails (for tests).
#[cfg(test)]
pub(crate) fn try_pool(id: &str) -> Result<Pool, StructureError> {
    let source = plank_data::worldgen::template_pool(id)
        .ok_or_else(|| structure_error(format!("unknown pool {id}")))?;
    let value: Value = serde_json::from_str(source)
        .map_err(|error| structure_error(format!("{id}: {error}")))?;
    Pool::decode(id, &value)
}
