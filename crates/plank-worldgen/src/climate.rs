//! Quantized climate parameters and deterministic nearest-biome search.
//!
//! Minecraft's biome parameter space has six sampled axes plus a fixed offset cost. Values are
//! quantized from `f32` before distance calculations. Search uses vanilla's stable 19-way R-tree,
//! including its previous-result tie behavior.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

thread_local! {
    static LAST_RESULTS: RefCell<HashMap<usize, usize>> = RefCell::new(HashMap::new());
}

static NEXT_CACHE_ID: AtomicUsize = AtomicUsize::new(0);

/// Quantizes one climate coordinate with Java's `(long)(value * 10000.0F)` semantics.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the 26.3 climate format deliberately narrows a bounded f32 to Java long"
)]
pub fn quantize_coord(value: f32) -> i64 {
    (value * 10_000.0) as i64
}

/// An inclusive interval on one quantized climate axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parameter {
    min: i64,
    max: i64,
}

impl Parameter {
    /// A one-value interval.
    pub fn point(value: f32) -> Self {
        Self::span(value, value)
    }

    /// An inclusive interval. Panics when `min > max`, matching invalid bootstrap data.
    pub fn span(min: f32, max: f32) -> Self {
        assert!(min <= max, "climate parameter min exceeds max");
        Self {
            min: quantize_coord(min),
            max: quantize_coord(max),
        }
    }

    /// Combines the outer endpoints of two ordered intervals.
    pub const fn spanning(min: Self, max: Self) -> Self {
        assert!(min.min <= max.max, "climate parameter min exceeds max");
        Self {
            min: min.min,
            max: max.max,
        }
    }

    /// Distance from `target` to this interval, or zero when it lies inside.
    pub const fn distance(self, target: i64) -> i64 {
        let above = target - self.max;
        let below = self.min - target;
        if above > 0 {
            above
        } else if below > 0 {
            below
        } else {
            0
        }
    }

    /// Quantized upper endpoint, used by the bootstrap's negative/positive weirdness variants.
    pub const fn max(self) -> i64 {
        self.max
    }

    const fn min(self) -> i64 {
        self.min
    }

    const fn span_with(self, other: Self) -> Self {
        Self {
            min: if self.min < other.min {
                self.min
            } else {
                other.min
            },
            max: if self.max > other.max {
                self.max
            } else {
                other.max
            },
        }
    }
}

/// Six quantized values sampled from the noise router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetPoint {
    values: [i64; 6],
}

impl TargetPoint {
    /// Quantizes temperature, humidity, continentalness, erosion, depth and weirdness.
    pub fn from_floats(
        temperature: f32,
        humidity: f32,
        continentalness: f32,
        erosion: f32,
        depth: f32,
        weirdness: f32,
    ) -> Self {
        Self {
            values: [
                quantize_coord(temperature),
                quantize_coord(humidity),
                quantize_coord(continentalness),
                quantize_coord(erosion),
                quantize_coord(depth),
                quantize_coord(weirdness),
            ],
        }
    }

    fn parameter_array(self) -> [i64; 7] {
        [
            self.values[0],
            self.values[1],
            self.values[2],
            self.values[3],
            self.values[4],
            self.values[5],
            0,
        ]
    }
}

/// One biome's six intervals and fixed offset cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParameterPoint {
    parameters: [Parameter; 6],
    offset: i64,
}

impl ParameterPoint {
    /// Creates one point in the seven-dimensional search space.
    #[allow(
        clippy::too_many_arguments,
        reason = "the public shape is the six fixed climate axes plus offset"
    )]
    pub fn new(
        temperature: Parameter,
        humidity: Parameter,
        continentalness: Parameter,
        erosion: Parameter,
        depth: Parameter,
        weirdness: Parameter,
        offset: f32,
    ) -> Self {
        Self {
            parameters: [
                temperature,
                humidity,
                continentalness,
                erosion,
                depth,
                weirdness,
            ],
            offset: quantize_coord(offset),
        }
    }

    /// Squared interval distance over all axes plus the point's fixed offset.
    pub fn fitness(self, target: &TargetPoint) -> i64 {
        let axes = self
            .parameters
            .iter()
            .zip(target.values)
            .map(|(parameter, target)| parameter.distance(target))
            .map(|distance| distance * distance)
            .sum::<i64>();
        axes + self.offset * self.offset
    }

    fn parameter_space(self) -> [Parameter; 7] {
        [
            self.parameters[0],
            self.parameters[1],
            self.parameters[2],
            self.parameters[3],
            self.parameters[4],
            self.parameters[5],
            Parameter {
                min: self.offset,
                max: self.offset,
            },
        ]
    }
}

/// Invalid climate parameter-list construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClimateError;

impl fmt::Display for ClimateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("climate parameter list must not be empty")
    }
}

impl std::error::Error for ClimateError {}

/// Ordered biome parameters indexed by vanilla's stable 19-way R-tree.
#[derive(Debug, Clone)]
pub struct ParameterList<T> {
    values: Vec<(ParameterPoint, T)>,
    index: RTree,
    cache_id: usize,
}

impl<T> ParameterList<T> {
    /// Creates a non-empty parameter list.
    pub fn new(values: Vec<(ParameterPoint, T)>) -> Result<Self, ClimateError> {
        if values.is_empty() {
            Err(ClimateError)
        } else {
            let index = RTree::create(&values);
            Ok(Self {
                values,
                index,
                cache_id: NEXT_CACHE_ID.fetch_add(1, Ordering::Relaxed),
            })
        }
    }

    /// Finds the value with minimum fitness using vanilla's tree order and previous-result cache.
    pub fn find(&self, target: &TargetPoint) -> &T {
        let previous = LAST_RESULTS.with(|results| results.borrow().get(&self.cache_id).copied());
        let index = self.index.search(target.parameter_array(), previous);
        LAST_RESULTS.with(|results| {
            results.borrow_mut().insert(self.cache_id, index);
        });
        &self.values[index].1
    }

    /// Bootstrap entries in insertion order.
    pub fn values(&self) -> &[(ParameterPoint, T)] {
        &self.values
    }
}

#[derive(Debug, Clone)]
struct RTree {
    root: Arc<RTreeNode>,
    leaf_spaces: Vec<[Parameter; 7]>,
}

#[allow(
    clippy::manual_midpoint,
    reason = "the bounded climate values must use Java's `(min + max) / 2` rounding order"
)]
impl RTree {
    const DIMENSIONS: usize = 7;
    const CHILDREN_PER_NODE: usize = 19;

    fn create<T>(values: &[(ParameterPoint, T)]) -> Self {
        let leaf_spaces = values
            .iter()
            .map(|(point, _)| point.parameter_space())
            .collect::<Vec<_>>();
        let leaves = leaf_spaces
            .iter()
            .enumerate()
            .map(|(index, parameter_space)| {
                Arc::new(RTreeNode::Leaf {
                    parameter_space: *parameter_space,
                    index,
                })
            })
            .collect();
        Self {
            root: Self::build(leaves),
            leaf_spaces,
        }
    }

    fn build(mut children: Vec<Arc<RTreeNode>>) -> Arc<RTreeNode> {
        if children.len() == 1 {
            return children.remove(0);
        }
        if children.len() <= Self::CHILDREN_PER_NODE {
            children.sort_by_key(|node| {
                node.parameter_space()
                    .iter()
                    .map(|parameter| ((parameter.min() + parameter.max()) / 2).abs())
                    .sum::<i64>()
            });
            return Arc::new(RTreeNode::subtree(children));
        }

        let mut minimum_cost = i64::MAX;
        let mut minimum_dimension = 0;
        let mut minimum_buckets = Vec::new();
        for dimension in 0..Self::DIMENSIONS {
            Self::sort_nodes(&mut children, dimension, false);
            let buckets = Self::bucketize(&children);
            let total_cost = buckets
                .iter()
                .map(|bucket| {
                    RTreeNode::bounds(bucket)
                        .iter()
                        .map(|parameter| (parameter.max() - parameter.min()).abs())
                        .sum::<i64>()
                })
                .sum::<i64>();
            if minimum_cost > total_cost {
                minimum_cost = total_cost;
                minimum_dimension = dimension;
                minimum_buckets = buckets;
            }
        }
        minimum_buckets.sort_by(|left, right| {
            let left_bounds = RTreeNode::bounds(left);
            let right_bounds = RTreeNode::bounds(right);
            Self::compare_spaces(&left_bounds, &right_bounds, minimum_dimension, true)
        });
        Arc::new(RTreeNode::subtree(
            minimum_buckets.into_iter().map(Self::build).collect(),
        ))
    }

    fn sort_nodes(nodes: &mut [Arc<RTreeNode>], dimension: usize, absolute: bool) {
        nodes.sort_by(|left, right| {
            Self::compare_spaces(
                left.parameter_space(),
                right.parameter_space(),
                dimension,
                absolute,
            )
        });
    }

    fn compare_spaces(
        left: &[Parameter; 7],
        right: &[Parameter; 7],
        dimension: usize,
        absolute: bool,
    ) -> std::cmp::Ordering {
        for offset in 0..Self::DIMENSIONS {
            let axis = (dimension + offset) % Self::DIMENSIONS;
            let left_center = (left[axis].min() + left[axis].max()) / 2;
            let right_center = (right[axis].min() + right[axis].max()) / 2;
            let left_key = if absolute {
                left_center.abs()
            } else {
                left_center
            };
            let right_key = if absolute {
                right_center.abs()
            } else {
                right_center
            };
            let ordering = left_key.cmp(&right_key);
            if ordering != std::cmp::Ordering::Equal {
                return ordering;
            }
        }
        std::cmp::Ordering::Equal
    }

    fn bucketize(nodes: &[Arc<RTreeNode>]) -> Vec<Vec<Arc<RTreeNode>>> {
        let mut expected: usize = 1;
        while expected
            .checked_mul(Self::CHILDREN_PER_NODE)
            .is_some_and(|next| next < nodes.len())
        {
            expected *= Self::CHILDREN_PER_NODE;
        }
        nodes
            .chunks(expected)
            .map(<[Arc<RTreeNode>]>::to_vec)
            .collect()
    }

    fn search(&self, target: [i64; 7], candidate: Option<usize>) -> usize {
        let candidate =
            candidate.map(|index| (index, parameter_distance(&self.leaf_spaces[index], &target)));
        self.root
            .search(&target, candidate)
            .map_or(0, |(index, _)| index)
    }
}

#[derive(Debug)]
enum RTreeNode {
    Leaf {
        parameter_space: [Parameter; 7],
        index: usize,
    },
    SubTree {
        parameter_space: [Parameter; 7],
        children: Vec<Arc<Self>>,
    },
}

impl RTreeNode {
    fn subtree(children: Vec<Arc<Self>>) -> Self {
        Self::SubTree {
            parameter_space: Self::bounds(&children),
            children,
        }
    }

    fn bounds(children: &[Arc<Self>]) -> [Parameter; 7] {
        let mut bounds = *children[0].parameter_space();
        for child in &children[1..] {
            for (bound, parameter) in bounds.iter_mut().zip(child.parameter_space()) {
                *bound = bound.span_with(*parameter);
            }
        }
        bounds
    }

    fn parameter_space(&self) -> &[Parameter; 7] {
        match self {
            Self::Leaf {
                parameter_space, ..
            }
            | Self::SubTree {
                parameter_space, ..
            } => parameter_space,
        }
    }

    fn distance(&self, target: &[i64; 7]) -> i64 {
        parameter_distance(self.parameter_space(), target)
    }

    fn search(&self, target: &[i64; 7], candidate: Option<(usize, i64)>) -> Option<(usize, i64)> {
        match self {
            Self::Leaf { index, .. } => Some((*index, self.distance(target))),
            Self::SubTree { children, .. } => {
                let mut closest = candidate;
                let mut minimum = candidate.map_or(i64::MAX, |(_, distance)| distance);
                for child in children {
                    let child_distance = child.distance(target);
                    if minimum > child_distance {
                        let leaf = child.search(target, closest);
                        if let Some((index, leaf_distance)) = leaf
                            && minimum > leaf_distance
                        {
                            minimum = leaf_distance;
                            closest = Some((index, leaf_distance));
                        }
                    }
                }
                closest
            }
        }
    }
}

fn parameter_distance(parameters: &[Parameter; 7], target: &[i64; 7]) -> i64 {
    parameters
        .iter()
        .zip(target)
        .map(|(parameter, target)| parameter.distance(*target))
        .map(|distance| distance * distance)
        .sum()
}
