//! Quantized climate parameters and deterministic nearest-biome search.
//!
//! Minecraft's biome parameter space has six sampled axes plus a fixed offset cost. Values are
//! quantized from `f32` before distance calculations; equal-fitness entries keep bootstrap
//! insertion order.

use std::fmt;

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

/// Ordered biome parameters. Linear search is exact and retains the first entry on a tie.
#[derive(Debug, Clone)]
pub struct ParameterList<T> {
    values: Vec<(ParameterPoint, T)>,
}

impl<T> ParameterList<T> {
    /// Creates a non-empty parameter list.
    pub fn new(values: Vec<(ParameterPoint, T)>) -> Result<Self, ClimateError> {
        if values.is_empty() {
            Err(ClimateError)
        } else {
            Ok(Self { values })
        }
    }

    /// Finds the value with minimum fitness, retaining insertion order for equal distances.
    pub fn find(&self, target: &TargetPoint) -> &T {
        let (first_point, first_value) = &self.values[0];
        let mut best_fitness = first_point.fitness(target);
        let mut best = first_value;
        for (point, value) in &self.values[1..] {
            let fitness = point.fitness(target);
            if fitness < best_fitness {
                best_fitness = fitness;
                best = value;
            }
        }
        best
    }

    /// Bootstrap entries in insertion order.
    pub fn values(&self) -> &[(ParameterPoint, T)] {
        &self.values
    }
}
