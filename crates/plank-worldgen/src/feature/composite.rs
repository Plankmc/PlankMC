//! Features that only choose or chain other placed features: the selectors, `sequence` and
//! `overlay`.

use std::sync::Arc;

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;

use super::config::FeatureKind;
use super::{FeatureContext, FeatureError, PlacedFeature, Placer, Resolver, invalid};
use crate::random::Random;

/// Decodes the composite feature types; `None` for other types.
pub(super) fn decode(
    kind: FeatureKind,
    value: &Value,
    resolver: &mut Resolver<'_>,
) -> Result<Option<Arc<dyn Placer>>, FeatureError> {
    let placer: Arc<dyn Placer> = match kind {
        FeatureKind::RandomSelector => {
            let mut features = Vec::new();
            for entry in list(value, "features")? {
                #[allow(clippy::cast_possible_truncation)]
                let chance = entry
                    .get("chance")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| invalid("random_selector entry needs a chance"))?
                    as f32;
                let feature = resolver.placed(
                    entry
                        .get("feature")
                        .ok_or_else(|| invalid("random_selector entry needs a feature"))?,
                )?;
                features.push((feature, chance));
            }
            let default = resolver.placed(
                value
                    .get("default")
                    .ok_or_else(|| invalid("random_selector needs a default"))?,
            )?;
            Arc::new(RandomSelector { features, default })
        }
        FeatureKind::SimpleRandomSelector => Arc::new(SimpleRandomSelector {
            features: placed_list(value, "features", resolver)?,
        }),
        FeatureKind::WeightedRandomSelector => {
            let mut features = Vec::new();
            for entry in list(value, "features")? {
                let weight = entry
                    .get("weight")
                    .and_then(Value::as_i64)
                    .and_then(|weight| i32::try_from(weight).ok())
                    .ok_or_else(|| invalid("weighted entry needs a weight"))?;
                let feature = resolver.placed(
                    entry
                        .get("data")
                        .ok_or_else(|| invalid("weighted entry needs data"))?,
                )?;
                features.push((feature, weight));
            }
            Arc::new(WeightedRandomSelector { features })
        }
        FeatureKind::RandomBooleanSelector => Arc::new(RandomBooleanSelector {
            if_true: resolver.placed(
                value
                    .get("feature_true")
                    .ok_or_else(|| invalid("random_boolean_selector needs feature_true"))?,
            )?,
            if_false: resolver.placed(
                value
                    .get("feature_false")
                    .ok_or_else(|| invalid("random_boolean_selector needs feature_false"))?,
            )?,
        }),
        FeatureKind::Sequence => Arc::new(Sequence {
            features: placed_list(value, "features", resolver)?,
        }),
        FeatureKind::Overlay => Arc::new(Overlay {
            features: placed_list(value, "features", resolver)?,
        }),
        _ => return Ok(None),
    };
    Ok(Some(placer))
}

fn list<'v>(value: &'v Value, name: &str) -> Result<&'v [Value], FeatureError> {
    value
        .get(name)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(format!("missing feature list '{name}'")))
}

/// A placed-feature holder set: a list, or a single entry.
pub(super) fn placed_list(
    value: &Value,
    name: &str,
    resolver: &mut Resolver<'_>,
) -> Result<Vec<Arc<PlacedFeature>>, FeatureError> {
    let field = value
        .get(name)
        .ok_or_else(|| invalid(format!("missing feature list '{name}'")))?;
    match field.as_array() {
        Some(entries) => entries.iter().map(|entry| resolver.placed(entry)).collect(),
        None => Ok(vec![resolver.placed(field)?]),
    }
}

/// `random_selector`: the first entry whose chance passes, else the default.
#[derive(Debug)]
struct RandomSelector {
    features: Vec<(Arc<PlacedFeature>, f32)>,
    default: Arc<PlacedFeature>,
}

impl Placer for RandomSelector {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        for (feature, chance) in &self.features {
            if random.next_float() < *chance {
                return feature.place(context, random, origin);
            }
        }
        self.default.place(context, random, origin)
    }
}

/// `simple_random_selector`: one entry, uniformly.
#[derive(Debug)]
struct SimpleRandomSelector {
    features: Vec<Arc<PlacedFeature>>,
}

impl Placer for SimpleRandomSelector {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let len = i32::try_from(self.features.len()).unwrap_or(1);
        let index = usize::try_from(random.next_int_bounded(len)).unwrap_or(0);
        self.features[index].place(context, random, origin)
    }
}

/// `weighted_random_selector`: one entry by weight.
#[derive(Debug)]
struct WeightedRandomSelector {
    features: Vec<(Arc<PlacedFeature>, i32)>,
}

impl Placer for WeightedRandomSelector {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let total: i32 = self.features.iter().map(|(_, weight)| *weight).sum();
        if total <= 0 {
            return false;
        }
        let mut selection = random.next_int_bounded(total);
        for (feature, weight) in &self.features {
            selection -= weight;
            if selection < 0 {
                return feature.place(context, random, origin);
            }
        }
        false
    }
}

/// `random_boolean_selector`.
#[derive(Debug)]
struct RandomBooleanSelector {
    if_true: Arc<PlacedFeature>,
    if_false: Arc<PlacedFeature>,
}

impl Placer for RandomBooleanSelector {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        if random.next_boolean() {
            self.if_true.place(context, random, origin)
        } else {
            self.if_false.place(context, random, origin)
        }
    }
}

/// `sequence`: every entry in order, stopping at the first that places nothing.
#[derive(Debug)]
struct Sequence {
    features: Vec<Arc<PlacedFeature>>,
}

impl Placer for Sequence {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        for feature in &self.features {
            if !feature.place(context, random, origin) {
                return false;
            }
        }
        true
    }
}

/// `overlay`: every entry in order.
#[derive(Debug)]
struct Overlay {
    features: Vec<Arc<PlacedFeature>>,
}

impl Placer for Overlay {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let mut placed = false;
        for feature in &self.features {
            placed |= feature.place(context, random, origin);
        }
        placed
    }
}
