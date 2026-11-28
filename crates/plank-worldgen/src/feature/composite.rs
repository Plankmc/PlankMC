//! Features that only choose or chain other placed features: the selectors, `sequence`,
//! `overlay`, the coral shapes (`coral_tree`, `coral_claw`: the shape is the feature, each
//! coral block comes from a placed feature) and `no_op`.

use std::sync::Arc;

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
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
        FeatureKind::CoralTree => Arc::new(CoralTree {
            feature: coral_block(value, resolver)?,
        }),
        FeatureKind::CoralClaw => Arc::new(CoralClaw {
            feature: coral_block(value, resolver)?,
        }),
        FeatureKind::NoOp => Arc::new(NoOp),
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

fn coral_block(
    value: &Value,
    resolver: &mut Resolver<'_>,
) -> Result<Arc<PlacedFeature>, FeatureError> {
    resolver.placed(
        value
            .get("feature")
            .ok_or_else(|| invalid("coral feature needs a feature"))?,
    )
}

/// `Direction.Plane.HORIZONTAL` in vanilla's order.
const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `pos.relative(direction)`.
const fn step(pos: BlockPos, direction: Direction) -> BlockPos {
    let (x, y, z) = match direction {
        Direction::Down => (0, -1, 0),
        Direction::Up => (0, 1, 0),
        Direction::North => (0, 0, -1),
        Direction::South => (0, 0, 1),
        Direction::West => (-1, 0, 0),
        Direction::East => (1, 0, 0),
    };
    BlockPos::new(pos.x + x, pos.y + y, pos.z + z)
}

const fn opposite(direction: Direction) -> Direction {
    match direction {
        Direction::Down => Direction::Up,
        Direction::Up => Direction::Down,
        Direction::North => Direction::South,
        Direction::South => Direction::North,
        Direction::West => Direction::East,
        Direction::East => Direction::West,
    }
}

/// `getClockWise()` of a horizontal direction.
const fn clockwise(direction: Direction) -> Direction {
    match direction {
        Direction::North => Direction::East,
        Direction::East => Direction::South,
        Direction::South => Direction::West,
        Direction::West => Direction::North,
        other => other,
    }
}

/// `getCounterClockWise()` of a horizontal direction.
const fn counter_clockwise(direction: Direction) -> Direction {
    match direction {
        Direction::North => Direction::West,
        Direction::West => Direction::South,
        Direction::South => Direction::East,
        Direction::East => Direction::North,
        other => other,
    }
}

/// `Util.shuffle`: from the last slot down, each swapped with a slot drawn below it.
fn shuffle<T>(list: &mut [T], random: &mut Random) {
    for i in (2..=list.len()).rev() {
        let swap = random.next_int_bounded(i32::try_from(i).unwrap_or(i32::MAX));
        list.swap(i - 1, usize::try_from(swap).unwrap_or(0));
    }
}

/// `coral_tree`: a trunk of one to three coral blocks, then two to four branches (the
/// horizontal directions shuffled) climbing outwards; a block that cannot be placed ends the
/// trunk (successfully) or its branch.
#[derive(Debug)]
struct CoralTree {
    feature: Arc<PlacedFeature>,
}

impl Placer for CoralTree {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let mut pos = origin;
        let trunk_height = random.next_int_bounded(3) + 1;
        for _ in 0..trunk_height {
            if !self.feature.place(context, random, pos) {
                return true;
            }
            pos = step(pos, Direction::Up);
        }
        let top = pos;
        let branches = usize::try_from(random.next_int_bounded(3) + 2).unwrap_or(2);
        let mut directions = HORIZONTAL;
        shuffle(&mut directions, random);
        for &direction in &directions[..branches] {
            let mut pos = step(top, direction);
            let branch_height = random.next_int_bounded(5) + 2;
            let mut segment = 0;
            let mut index = 0;
            while index < branch_height && self.feature.place(context, random, pos) {
                segment += 1;
                pos = step(pos, Direction::Up);
                if index == 0 || (segment >= 2 && random.next_float() < 0.25) {
                    pos = step(pos, direction);
                    segment = 0;
                }
                index += 1;
            }
        }
        true
    }
}

/// `coral_claw`: one coral block at the origin, then two or three of the claw direction and
/// its two sides (shuffled), each running sideways and then along the claw direction.
#[derive(Debug)]
struct CoralClaw {
    feature: Arc<PlacedFeature>,
}

impl Placer for CoralClaw {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        if !self.feature.place(context, random, origin) {
            return false;
        }
        let claw = HORIZONTAL[usize::try_from(random.next_int_bounded(4)).unwrap_or(0)];
        let branches = usize::try_from(random.next_int_bounded(2) + 2).unwrap_or(2);
        let mut directions = [claw, clockwise(claw), counter_clockwise(claw)];
        shuffle(&mut directions, random);
        for &branch in &directions[..branches] {
            let sideways = random.next_int_bounded(2) + 1;
            let mut pos = step(origin, branch);
            let (segment, inwards) = if branch == claw {
                (claw, random.next_int_bounded(3) + 2)
            } else {
                pos = step(pos, Direction::Up);
                let segment = [branch, Direction::Up]
                    [usize::try_from(random.next_int_bounded(2)).unwrap_or(0)];
                (segment, random.next_int_bounded(3) + 3)
            };
            let mut index = 0;
            while index < sideways && self.feature.place(context, random, pos) {
                pos = step(pos, segment);
                index += 1;
            }
            pos = step(step(pos, opposite(segment)), Direction::Up);
            for _ in 0..inwards {
                pos = step(pos, claw);
                if !self.feature.place(context, random, pos) {
                    break;
                }
                if random.next_float() < 0.25 {
                    pos = step(pos, Direction::Up);
                }
            }
        }
        true
    }
}

/// `no_op`: places nothing and reports success.
#[derive(Debug)]
struct NoOp;

impl Placer for NoOp {
    fn place(&self, _: &mut FeatureContext<'_, '_>, _: &mut Random, _: BlockPos) -> bool {
        true
    }
}
