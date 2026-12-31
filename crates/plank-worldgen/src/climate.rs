//! Quantized climate parameters and deterministic nearest-biome search.
//!
//! Minecraft's biome parameter space has six sampled axes plus a fixed offset cost. Values are
//! quantized from `f32` before distance calculations. Search uses vanilla's stable 19-way R-tree,
//! including its previous-result tie behavior.

use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

thread_local! {
    /// The previous result of each parameter list, by its cache id (`usize::MAX`: none yet).
    /// A list's id is dense and grows with the process, so a vector replaces a hash map: no
    /// hashing per search.
    static LAST_RESULTS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    ///
    /// With `plus_one` (26.4) a target above the interval is one further: vanilla compares
    /// the first out-of-range block as one past the maximum. 26.3 passes `false` and keeps
    /// its original distance.
    #[inline]
    pub fn distance(self, target: i64, plus_one: bool) -> i64 {
        let above = if plus_one {
            target - self.max + 1
        } else {
            target - self.max
        };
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

    /// Quantized lower endpoint.
    pub const fn min(self) -> i64 {
        self.min
    }

    /// Both quantized endpoints, `(min, max)`.
    pub const fn bounds(self) -> (i64, i64) {
        (self.min, self.max)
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
    /// A target already in quantized climate units (a golden read back).
    pub const fn from_quantized(values: [i64; 6]) -> Self {
        Self { values }
    }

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    pub fn fitness(self, target: &TargetPoint, plus_one: bool) -> i64 {
        let axes = self
            .parameters
            .iter()
            .zip(target.values)
            .map(|(parameter, target)| parameter.distance(target, plus_one))
            .map(|distance| distance * distance)
            .sum::<i64>();
        axes + self.offset * self.offset
    }

    /// The six climate axes, in search order.
    pub fn axes(self) -> [Parameter; 6] {
        self.parameters
    }

    /// The point's fixed offset, quantized.
    pub const fn offset(self) -> i64 {
        self.offset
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

/// Ordered biome parameters indexed by vanilla's stable 19-way R-tree. The list is never
/// changed once built and its clones share its tables.
#[derive(Debug, Clone)]
pub struct ParameterList<T> {
    values: Arc<Vec<(ParameterPoint, T)>>,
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
                values: Arc::new(values),
                index,
                cache_id: NEXT_CACHE_ID.fetch_add(1, Ordering::Relaxed),
            })
        }
    }

    /// Finds the value with minimum fitness using vanilla's tree order and previous-result cache.
    pub fn find(&self, target: &TargetPoint) -> &T {
        let index = LAST_RESULTS.with(|results| {
            let mut results = results.borrow_mut();
            if results.len() <= self.cache_id {
                results.resize(self.cache_id + 1, usize::MAX);
            }
            let previous = (results[self.cache_id] != usize::MAX).then_some(results[self.cache_id]);
            // The release is resolved once per search; each rule has its own compiled search.
            let plus_one =
                plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
            let index = self
                .index
                .search(target.parameter_array(), previous, plus_one);
            results[self.cache_id] = index;
            index
        });
        &self.values[index].1
    }

    /// Finds the value for `target` under a chosen distance rule, without the
    /// previous-result cache: used to test what 26.4's rule changes.
    pub fn find_with_distance_rule(&self, target: &TargetPoint, plus_one: bool) -> &T {
        let index = self.index.search(target.parameter_array(), None, plus_one);
        &self.values[index].1
    }

    /// Whether `other` is a clone of this list, holding the same tables.
    pub fn shares_tables_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.values, &other.values)
    }

    /// Bootstrap entries in insertion order.
    pub fn values(&self) -> &[(ParameterPoint, T)] {
        &self.values
    }
}

#[derive(Debug, Clone)]
struct RTree {
    /// The tree as built; the search walks [`RTree::nodes`].
    #[cfg(test)]
    root: Arc<RTreeNode>,
    /// The tree laid out level by level: the root first, the children of a node side by side
    /// in their stored order.
    nodes: Arc<Vec<FlatNode>>,
    leaf_spaces: Arc<Vec<[Parameter; 7]>>,
    /// The axis order the spaces are stored in, narrowest interval first
    /// ([`RTree::axis_order`]); targets are permuted into it before a search.
    order: [u8; 7],
}

#[allow(
    clippy::manual_midpoint,
    reason = "the bounded climate values must use Java's `(min + max) / 2` rounding order"
)]
impl RTree {
    const DIMENSIONS: usize = 7;
    const CHILDREN_PER_NODE: usize = 19;

    fn create<T>(values: &[(ParameterPoint, T)]) -> Self {
        let mut leaf_spaces = values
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
        let root = Self::build(leaves);
        // The distance sums its axes in the stored order and stops once the partial sum
        // cannot beat the limit, so summing the narrowest axes first usually stops sooner.
        // Reordering the axes changes no distance (the sum is exact and every term is
        // non-negative) and the tree keeps its shape and child order: the build above is
        // untouched and only the stored spaces are permuted.
        let order = Self::axis_order(&leaf_spaces);
        let root = Arc::new(permuted(Arc::unwrap_or_clone(root), order));
        let nodes = Arc::new(flattened(&root));
        for space in &mut leaf_spaces {
            permute_space(space, order);
        }
        Self {
            #[cfg(test)]
            root,
            nodes,
            leaf_spaces: Arc::new(leaf_spaces),
            order,
        }
    }

    /// The axes by ascending mean interval width over the leaves, ties by axis index.
    fn axis_order(leaf_spaces: &[[Parameter; 7]]) -> [u8; 7] {
        let mut widths = [0i64; 7];
        for space in leaf_spaces {
            for (width, parameter) in widths.iter_mut().zip(space) {
                *width += parameter.max() - parameter.min();
            }
        }
        let mut order = [0, 1, 2, 3, 4, 5, 6];
        order.sort_by_key(|&axis| (widths[usize::from(axis)], axis));
        order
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

    fn search(&self, target: [i64; 7], candidate: Option<usize>, plus_one: bool) -> usize {
        if plus_one {
            self.search_by::<true>(target, candidate)
        } else {
            self.search_by::<false>(target, candidate)
        }
    }

    fn search_by<const PLUS_ONE: bool>(&self, target: [i64; 7], candidate: Option<usize>) -> usize {
        let mut permuted = [0i64; 7];
        for (axis, &source) in self.order.iter().enumerate() {
            permuted[axis] = target[usize::from(source)];
        }
        let target = permuted;
        let mut closest = candidate.map(|index| {
            (
                index,
                parameter_distance::<PLUS_ONE>(&self.leaf_spaces[index], &target, i64::MAX),
            )
        });
        let mut minimum = closest.map_or(i64::MAX, |(_, distance)| distance);
        // A distance is a sum of squares: zero is the minimum, and a leaf must be strictly
        // closer to replace the candidate, so nothing can improve on an exact candidate.
        if minimum != 0 {
            let root = &self.nodes[0];
            if root.count == 0 {
                let distance = parameter_distance::<PLUS_ONE>(&root.space, &target, minimum);
                if minimum > distance {
                    closest = Some((root.index, distance));
                }
            } else {
                self.visit::<PLUS_ONE>(root, &target, &mut closest, &mut minimum);
            }
        }
        closest.map_or(0, |(index, _)| index)
    }
}

impl RTree {
    /// Visits the children of the subtree `node` in tree order, keeping the first minimum: a
    /// candidate stays unless a leaf is strictly closer, so ties keep the previous result. A
    /// subtree is entered only when its bound is below the minimum; a leaf's bound is its own
    /// distance.
    fn visit<const PLUS_ONE: bool>(
        &self,
        node: &FlatNode,
        target: &[i64; 7],
        closest: &mut Option<(usize, i64)>,
        minimum: &mut i64,
    ) {
        for child in &self.nodes[node.index..node.index + node.count] {
            if *minimum == 0 {
                return;
            }
            let distance = parameter_distance::<PLUS_ONE>(&child.space, target, *minimum);
            if *minimum > distance {
                if child.count == 0 {
                    *minimum = distance;
                    *closest = Some((child.index, distance));
                } else {
                    self.visit::<PLUS_ONE>(child, target, closest, minimum);
                }
            }
        }
    }
}

/// One node of the flat tree.
#[derive(Debug)]
struct FlatNode {
    space: [Parameter; 7],
    /// A subtree's first child in the node list; a leaf's index in the parameter list.
    index: usize,
    /// A subtree's number of children; 0 for a leaf.
    count: usize,
}

/// The number of nodes of the tree under `node`, itself included.
fn node_count(node: &RTreeNode) -> usize {
    match node {
        RTreeNode::Leaf { .. } => 1,
        RTreeNode::SubTree { children, .. } => {
            1 + children
                .iter()
                .map(|child| node_count(child))
                .sum::<usize>()
        }
    }
}

/// The nodes of the tree under `root`, level by level.
fn flattened(root: &RTreeNode) -> Vec<FlatNode> {
    let count = node_count(root);
    let mut queue = Vec::with_capacity(count);
    queue.push(root);
    let mut nodes = Vec::with_capacity(count);
    let mut next = 0;
    while let Some(&node) = queue.get(next) {
        next += 1;
        nodes.push(match node {
            RTreeNode::Leaf {
                parameter_space,
                index,
            } => FlatNode {
                space: *parameter_space,
                index: *index,
                count: 0,
            },
            RTreeNode::SubTree {
                parameter_space,
                children,
            } => {
                let first = queue.len();
                queue.extend(children.iter().map(Arc::as_ref));
                FlatNode {
                    space: *parameter_space,
                    index: first,
                    count: children.len(),
                }
            }
        });
    }
    nodes
}

/// Reorders a parameter space into `order` (see [`RTree::axis_order`]).
fn permute_space(space: &mut [Parameter; 7], order: [u8; 7]) {
    let original = *space;
    for (axis, &source) in order.iter().enumerate() {
        space[axis] = original[usize::from(source)];
    }
}

/// The tree with every stored parameter space permuted into `order`; children keep their
/// order, so the visit order is unchanged.
fn permuted(node: RTreeNode, order: [u8; 7]) -> RTreeNode {
    match node {
        RTreeNode::Leaf {
            mut parameter_space,
            index,
        } => {
            permute_space(&mut parameter_space, order);
            RTreeNode::Leaf {
                parameter_space,
                index,
            }
        }
        RTreeNode::SubTree {
            mut parameter_space,
            children,
        } => {
            permute_space(&mut parameter_space, order);
            RTreeNode::SubTree {
                parameter_space,
                children: children
                    .into_iter()
                    .map(|child| Arc::new(permuted(Arc::unwrap_or_clone(child), order)))
                    .collect(),
            }
        }
    }
}

#[derive(Debug, Clone)]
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
}

/// Squared interval distance over the seven axes. The result is exact when it is below
/// `limit`; otherwise it is only known not to be (the last three axes are then left out, as
/// no term is negative). Callers only use a value below `limit` as a distance.
///
/// An interval has `min <= max`, so at most one side of [`Parameter::distance`] is positive
/// and the larger of the two, or zero, is the same value without a branch.
fn parameter_distance<const PLUS_ONE: bool>(
    parameters: &[Parameter; 7],
    target: &[i64; 7],
    limit: i64,
) -> i64 {
    let term = |axis: usize| {
        let Parameter { min, max } = parameters[axis];
        let above = target[axis] - max + i64::from(PLUS_ONE);
        let distance = above.max(min - target[axis]).max(0);
        distance * distance
    };
    let sum = term(0) + term(1) + term(2) + term(3);
    if sum >= limit {
        return sum;
    }
    sum + term(4) + term(5) + term(6)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::biome::MultiNoiseBiomeSource;
    use crate::density::DensityCompiler;

    #[test]
    fn the_branchless_distance_is_the_sum_of_the_axis_distances() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut value = |spread: u64| {
            i64::try_from(rng.next() % (2 * spread + 1)).unwrap_or(0)
                - i64::try_from(spread).unwrap_or(0)
        };
        for round in 0..200_000 {
            // Narrow spreads hit the interval ends often.
            let spread = if round % 2 == 0 { 3 } else { 25_000 };
            let parameters: [Parameter; 7] = std::array::from_fn(|_| {
                let (one, two) = (value(spread), value(spread));
                Parameter {
                    min: one.min(two),
                    max: one.max(two),
                }
            });
            let target: [i64; 7] = std::array::from_fn(|_| value(spread));
            let limit = value(spread).abs() * value(spread).abs();
            for plus_one in [false, true] {
                let exact: i64 = parameters
                    .iter()
                    .zip(target)
                    .map(|(parameter, target)| parameter.distance(target, plus_one).pow(2))
                    .sum();
                let got = if plus_one {
                    parameter_distance::<true>(&parameters, &target, limit)
                } else {
                    parameter_distance::<false>(&parameters, &target, limit)
                };
                if exact < limit {
                    assert_eq!(got, exact);
                } else {
                    assert!(got >= limit);
                }
            }
        }
    }

    #[test]
    fn distance_counts_the_first_block_above_the_interval_in_26_4_only() {
        let interval = Parameter::span(-0.15, 0.15);
        // The target 2000 is 500 above the quantized maximum 1500 in 26.3 and 501 in 26.4.
        assert_eq!(interval.distance(2000, false), 500);
        assert_eq!(interval.distance(2000, true), 501);
        assert_eq!(interval.distance(0, true), 0);
        assert_eq!(interval.distance(-2000, true), 500);
    }

    /// Deterministic xorshift, so a failure reproduces with the same targets.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: usize) -> usize {
            let bound = u64::try_from(bound).unwrap_or(u64::MAX);
            usize::try_from(self.next() % bound).unwrap_or(0)
        }

        /// A climate coordinate roughly in the sampled range, quantized to 1/10000.
        fn climate(&mut self) -> f32 {
            let quantized = i32::try_from(self.next() % 40_001).unwrap_or(0) - 20_000;
            f32::from(i16::try_from(quantized).unwrap_or(0)) / 10_000.0
        }
    }

    /// Leaf indices in the order the search visits them (children in stored order).
    fn tree_order(node: &RTreeNode, order: &mut Vec<usize>) {
        match node {
            RTreeNode::Leaf { index, .. } => order.push(*index),
            RTreeNode::SubTree { children, .. } => {
                for child in children {
                    tree_order(child, order);
                }
            }
        }
    }

    /// Brute force over every leaf in tree order with vanilla's previous-result rule: the
    /// candidate stays unless a leaf is strictly closer, so a tie keeps it. Independent of
    /// the R-tree's bounds and of [`parameter_distance`]: it uses [`ParameterPoint::fitness`].
    fn exhaustive<T>(
        values: &[(ParameterPoint, T)],
        order: &[usize],
        target: &TargetPoint,
        candidate: Option<usize>,
        plus_one: bool,
    ) -> usize {
        let mut best = candidate;
        let mut minimum =
            candidate.map_or(i64::MAX, |index| values[index].0.fitness(target, plus_one));
        for &index in order {
            let fitness = values[index].0.fitness(target, plus_one);
            if minimum > fitness {
                minimum = fitness;
                best = Some(index);
            }
        }
        best.unwrap_or(0)
    }

    fn check_sequence<T>(
        values: &[(ParameterPoint, T)],
        tree: &RTree,
        targets: &[TargetPoint],
        label: &str,
    ) {
        let mut order = Vec::with_capacity(values.len());
        tree_order(&tree.root, &mut order);
        assert_eq!(order.len(), values.len());
        let mut candidate = None;
        for (step, target) in targets.iter().enumerate() {
            for plus_one in [false, true] {
                let expected = exhaustive(values, &order, target, candidate, plus_one);
                let actual = tree.search(target.parameter_array(), candidate, plus_one);
                assert_eq!(
                    actual, expected,
                    "{label} step {step} hint {candidate:?} plus_one {plus_one}"
                );
                if plus_one {
                    candidate = Some(actual);
                }
            }
            // Every leaf must also be a valid hint, not only the previous result.
            for hint in [None, Some(order[step % order.len()])] {
                let expected = exhaustive(values, &order, target, hint, false);
                assert_eq!(
                    tree.search(target.parameter_array(), hint, false),
                    expected,
                    "{label} step {step} hint {hint:?}"
                );
            }
        }
    }

    fn random_targets(rng: &mut Rng, count: usize) -> Vec<TargetPoint> {
        (0..count)
            .map(|_| {
                TargetPoint::from_floats(
                    rng.climate(),
                    rng.climate(),
                    rng.climate(),
                    rng.climate(),
                    rng.climate(),
                    rng.climate(),
                )
            })
            .collect()
    }

    /// Boundary targets around real parameter points: every axis at an interval endpoint,
    /// just inside it, or at the interval midpoint, so bounds prune exactly at equality.
    fn adversarial_targets(
        rng: &mut Rng,
        values: &[(ParameterPoint, u32)],
        count: usize,
    ) -> Vec<TargetPoint> {
        let mut targets = Vec::with_capacity(count);
        while targets.len() < count {
            let point = values[rng.below(values.len())].0.parameter_space();
            let mut axes = [0i64; 6];
            for (axis, value) in axes.iter_mut().enumerate() {
                let (min, max) = (point[axis].min(), point[axis].max());
                *value = match rng.next() % 5 {
                    0 => min,
                    1 => max,
                    2 => min - 1,
                    3 => max + 1,
                    _ => min + (max - min) / 2,
                };
            }
            targets.push(TargetPoint { values: axes });
        }
        targets
    }

    #[test]
    fn the_search_matches_the_exhaustive_scan_on_tied_synthetic_lists() {
        let zero = Parameter::point(0.0);
        let point = |temperature: f32, offset: f32| {
            ParameterPoint::new(
                Parameter::point(temperature),
                zero,
                zero,
                zero,
                zero,
                zero,
                offset,
            )
        };
        // Two identical points tie everywhere; the others tie with them on some targets.
        let values = vec![
            (point(0.0, 0.0), 0u32),
            (point(0.0, 0.0), 1),
            (point(0.5, 0.0), 2),
            (point(-0.5, 0.0), 3),
            (point(0.25, 0.25), 4),
        ];
        let list = ParameterList::new(values.clone()).unwrap();
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut targets = random_targets(&mut rng, 500);
        for temperature in [-0.5, -0.25, 0.0, 0.25, 0.5] {
            targets.push(TargetPoint::from_floats(
                temperature,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
            ));
        }
        check_sequence(&values, &list.index, &targets, "synthetic");
    }

    #[test]
    fn the_search_matches_the_exhaustive_scan_on_every_biome_source() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut rng = Rng(0x1234_5678_9abc_def0);
        for preset in ["minecraft:overworld", "minecraft:nether"] {
            let source = MultiNoiseBiomeSource::from_preset(preset).unwrap();
            let values = source.parameters().values();
            let mut targets = random_targets(&mut rng, 1_000);
            targets.extend(adversarial_targets(&mut rng, values, 300));
            check_sequence(values, &source.parameters().index, &targets, preset);
        }
    }

    /// The climate the real routers produce, including the world presets that reuse the
    /// overworld biome source (large biomes and amplified), through the public sampler.
    #[test]
    fn the_search_matches_the_exhaustive_scan_on_router_climate() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut rng = Rng(0xdead_beef_cafe_f00d);
        for (settings, preset) in [
            ("minecraft:overworld", "minecraft:overworld"),
            ("minecraft:large_biomes", "minecraft:overworld"),
            ("minecraft:amplified", "minecraft:overworld"),
            ("minecraft:nether", "minecraft:nether"),
        ] {
            let source = MultiNoiseBiomeSource::from_preset(preset).unwrap();
            let compiled = DensityCompiler::new(1_234_567)
                .compile_settings(settings)
                .unwrap();
            let router = compiled.router();
            let mut targets = Vec::new();
            for (chunk_x, chunk_z) in [(0, 0), (-1, -1), (17, -42)] {
                for x in 0..4 {
                    for quart_y in (-16..80).step_by(7) {
                        for z in 0..4 {
                            if let Some(target) =
                                router.climate_target(chunk_x * 4 + x, quart_y, chunk_z * 4 + z)
                            {
                                targets.push(target);
                            }
                        }
                    }
                }
            }
            // Sample a bounded share of the grid so the exhaustive scan stays cheap.
            targets.retain(|_| rng.next().is_multiple_of(8));
            check_sequence(
                source.parameters().values(),
                &source.parameters().index,
                &targets,
                settings,
            );
        }
    }

    /// The three cells where the 26.3 world lab (seed 1234567890, 289 chunks) differed from
    /// Paper: the quantized targets are the official jar's (measured with the
    /// `BiomeCells` probe), and the nearest leaves are an exact tie at the first cell, a
    /// `sulfur_caves` win by 1496 at the second and a `bamboo_jungle` win by 1 at the third.
    /// Paper's `nextDouble` runs in float arithmetic where the official jar's runs in
    /// double, which shifts its perlin offsets by about 1e-7 and lands one quantization
    /// unit away at each cell (see "Biome climate sampling" in the known-differences doc).
    #[test]
    fn the_three_lab_cells_keep_the_official_jar_targets() {
        type Case = ((i32, i32, i32), [i64; 6], i64, &'static [&'static str]);
        plank_mojang::testing::install_templates().expect("official server jar");
        let source = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();
        let compiled = DensityCompiler::new(1_234_567_890)
            .compile_settings("minecraft:overworld")
            .unwrap();
        let router = compiled.router();
        let values = source.parameters().values();
        let id = |name: &str| crate::biome_id(name).expect("biome registered");
        let cases: [Case; 4] = [
            (
                (-17, 0, -10),
                [2531, 2526, -115, 970, 5526, -4962],
                20_016_676,
                &["minecraft:jungle", "minecraft:lush_caves"],
            ),
            (
                (-14, 1, -31),
                [2641, 1835, -717, 1120, 5045, -4877],
                24_550_529,
                &["minecraft:sulfur_caves"],
            ),
            (
                (21, -16, 14),
                [2888, 3448, -1099, 2206, 9829, 946],
                29_241,
                &["minecraft:bamboo_jungle"],
            ),
            (
                (21, 79, 14),
                [2888, 3448, -1099, 2206, -19_858, 946],
                394_340_164,
                &["minecraft:bamboo_jungle"],
            ),
        ];
        for ((quart_x, quart_y, quart_z), expected, minimum, winners) in cases {
            let target = router
                .climate_target(quart_x, quart_y, quart_z)
                .expect("climate outputs");
            assert_eq!(
                target,
                TargetPoint::from_quantized(expected),
                "quart ({quart_x}, {quart_y}, {quart_z})"
            );
            let scored: Vec<(i64, u32)> = values
                .iter()
                .map(|(point, biome)| (point.fitness(&target, false), *biome))
                .collect();
            let best = scored.iter().map(|(fitness, _)| *fitness).min().unwrap();
            assert_eq!(best, minimum, "quart ({quart_x}, {quart_y}, {quart_z})");
            let mut tied: Vec<u32> = scored
                .iter()
                .filter(|(fitness, _)| *fitness == best)
                .map(|(_, biome)| *biome)
                .collect();
            tied.sort_unstable();
            tied.dedup();
            let mut want: Vec<u32> = winners.iter().map(|name| id(name)).collect();
            want.sort_unstable();
            assert_eq!(tied, want, "quart ({quart_x}, {quart_y}, {quart_z})");
        }
    }
}
