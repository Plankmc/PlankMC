//! Timelines (M9b design D6): the `minecraft:timeline` registry entries and the attribute tracks
//! they carry for the attributes M9b reads ([`super::attributes::DEFINITIONS`]).
//!
//! A track is a list of keyframes (tick, argument) sampled at its timeline's clock (vanilla
//! `KeyframeTrackSampler`): with a period the clock wraps (`floorMod`) and the segments wrap
//! around it (last keyframe one period back → first, the keyframe pairs, last → first one period
//! on); a sample at or before a segment's start is its start value, at or after its end its end
//! value, and in between the eased fraction (`constant` → 0, `linear`, or a CSS-style
//! `cubic_bezier`) interpolates the arguments with the attribute type's keyframe interpolation
//! ([`Argument::lerp`]). The sampled argument then modifies the value of the layers below
//! through the track's modifier (override by default).
//!
//! Tracks of attributes M9b does not read (colours, sounds, villager activities, ...) are not
//! parsed. The application's `world_state/timelines.rs` keeps the clock time markers `/time`
//! uses.

use plank_data::game_data::PerVersion;
use serde_json::Value as Json;

use super::attributes::{self, Argument, Kind, Op, Value, json_f32};

/// An easing curve over the fraction of a segment (vanilla `EasingType`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Easing {
    /// `constant`: always 0 (a segment holds its start value).
    Constant,
    /// `linear` (the default).
    Linear,
    /// `cubic_bezier`: a CSS-style cubic Bézier ease.
    CubicBezier(CubicBezier),
}

impl Easing {
    /// The eased fraction of `x` in 0..1.
    pub fn apply(&self, x: f32) -> f32 {
        match self {
            Self::Constant => 0.0,
            Self::Linear => x,
            Self::CubicBezier(curve) => curve.apply(x),
        }
    }
}

/// A cubic polynomial `((a·t + b)·t + c)·t` of one coordinate of a Bézier curve.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cubic {
    a: f32,
    b: f32,
    c: f32,
}

impl Cubic {
    /// The polynomial of a curve from 0 to 1 with control coordinates `v1`, `v2`.
    fn from_controls(v1: f32, v2: f32) -> Self {
        Self {
            a: 3.0 * v1 - 3.0 * v2 + 1.0,
            b: -6.0 * v1 + 3.0 * v2,
            c: 3.0 * v1,
        }
    }

    fn sample(self, t: f32) -> f32 {
        ((self.a * t + self.b) * t + self.c) * t
    }

    fn gradient(self, t: f32) -> f32 {
        (3.0 * self.a * t + 2.0 * self.b) * t + self.c
    }
}

/// A cubic Bézier ease through (0, 0), (`x1`, `y1`), (`x2`, `y2`), (1, 1), solved for `t` in
/// `f32` like vanilla: up to four Newton–Raphson steps (each clamped to ±0.25, stopping when
/// the error is below 1e-5 or the slope too flat), then bisection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier {
    x: Cubic,
    y: Cubic,
}

impl CubicBezier {
    /// The ease with control points (`x1`, `y1`) and (`x2`, `y2`).
    pub fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self {
            x: Cubic::from_controls(x1, x2),
            y: Cubic::from_controls(y1, y2),
        }
    }

    /// The eased value at `x`.
    pub fn apply(&self, x: f32) -> f32 {
        self.y.sample(self.solve_t(x))
    }

    fn solve_t(&self, x: f32) -> f32 {
        let mut t = x;
        for _ in 0..4 {
            let error = self.x.sample(t) - x;
            if error.abs() < 1.0e-5 {
                return t;
            }
            let gradient = self.x.gradient(t);
            if gradient < 1.0e-5 {
                break;
            }
            t -= (error / gradient).clamp(-0.25, 0.25);
        }
        self.bisect(x, t)
    }

    fn bisect(&self, x: f32, initial: f32) -> f32 {
        let (mut t0, mut t1) = (0.0f32, 1.0f32);
        let mut t = initial;
        while t0 < t1 {
            let error = self.x.sample(t) - x;
            if error.abs() < 1.0e-5 {
                return t;
            }
            if error < 0.0 {
                t0 = t;
            } else {
                t1 = t;
            }
            // Java's `(t1 + t0) / 2.0F`: halving is exact, so this rounds the same.
            t = f32::midpoint(t1, t0);
        }
        t
    }
}

/// One segment between two keyframes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Segment {
    easing: Easing,
    from_ticks: i32,
    from: Argument,
    to_ticks: i32,
    to: Argument,
}

/// An attribute track of a timeline (vanilla `AttributeTrack` with its baked sampler).
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// The attribute id, e.g. `minecraft:gameplay/sky_light_level`.
    pub attribute: &'static str,
    /// The modifier applying the sampled argument.
    pub op: Op,
    /// The keyframes, in tick order.
    pub keyframes: Vec<(i32, Argument)>,
    /// The easing between keyframes.
    pub easing: Easing,
    period_ticks: Option<i32>,
    segments: Vec<Segment>,
}

impl Track {
    /// A track over `keyframes` (in tick order, not empty) of a timeline with `period_ticks`.
    pub fn new(
        attribute: &'static str,
        op: Op,
        keyframes: Vec<(i32, Argument)>,
        easing: Easing,
        period_ticks: Option<i32>,
    ) -> Option<Self> {
        let segments = segments(&keyframes, easing, period_ticks)?;
        Some(Self {
            attribute,
            op,
            keyframes,
            easing,
            period_ticks,
            segments,
        })
    }

    /// The sampled argument at the clock's total ticks `ticks`.
    pub fn sample(&self, ticks: i64) -> Argument {
        // A repeating timeline folds the clock into its period before anything reads it.
        let now = self
            .period_ticks
            .map_or(ticks, |period| ticks.rem_euclid(i64::from(period)));
        // The first segment still running wins; past them all, the closing one answers.
        let running = self
            .segments
            .iter()
            .find(|candidate| now < i64::from(candidate.to_ticks));
        let Some(&Segment {
            easing,
            from_ticks,
            from,
            to_ticks,
            to,
        }) = running.or_else(|| self.segments.last())
        else {
            return Argument::Float {
                value: 0.0,
                alpha: 1.0,
            };
        };
        if now <= i64::from(from_ticks) {
            return from;
        }
        if now >= i64::from(to_ticks) {
            return to;
        }
        let elapsed = now - i64::from(from_ticks);
        let span = to_ticks - from_ticks;
        // Java divides `(float) elapsed` by the int span promoted to float.
        #[allow(clippy::cast_precision_loss)]
        let fraction = elapsed as f32 / span as f32;
        Argument::lerp(easing.apply(fraction), from, to)
    }

    /// The track's layer over `subject` at the clock's total ticks `ticks`.
    pub fn apply(&self, subject: Value, ticks: i64) -> Value {
        attributes::apply(self.op, subject, self.sample(ticks))
    }
}

/// `KeyframeTrackSampler.bakeSegments`.
fn segments(
    keyframes: &[(i32, Argument)],
    easing: Easing,
    period_ticks: Option<i32>,
) -> Option<Vec<Segment>> {
    let (first, last) = (*keyframes.first()?, *keyframes.last()?);
    if keyframes.len() == 1 {
        return Some(vec![Segment {
            easing: Easing::Constant,
            from_ticks: 0,
            from: first.1,
            to_ticks: 0,
            to: first.1,
        }]);
    }
    let segment = |from: (i32, Argument), from_ticks, to: (i32, Argument), to_ticks| Segment {
        easing,
        from_ticks,
        from: from.1,
        to_ticks,
        to: to.1,
    };
    let mut segments = Vec::with_capacity(keyframes.len() + 1);
    if let Some(period) = period_ticks {
        segments.push(segment(last, last.0 - period, first, first.0));
    }
    for pair in keyframes.windows(2) {
        segments.push(segment(pair[0], pair[0].0, pair[1], pair[1].0));
    }
    if let Some(period) = period_ticks {
        segments.push(segment(last, last.0, first, first.0 + period));
    }
    Some(segments)
}

/// A `minecraft:timeline` registry entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Timeline {
    /// The timeline id, e.g. `minecraft:day`.
    pub id: String,
    /// The world clock it follows, e.g. `minecraft:overworld`.
    pub clock: String,
    /// The period in ticks, if it repeats.
    pub period_ticks: Option<i32>,
    /// Its tracks of the attributes M9b reads.
    pub tracks: Vec<Track>,
}

impl Timeline {
    /// The track of `attribute`, if the timeline has one.
    pub fn track(&self, attribute: &str) -> Option<&Track> {
        self.tracks
            .iter()
            .find(|track| track.attribute == attribute)
    }
}

/// Every timeline of the registry data, in registry order.
pub fn timelines() -> &'static [Timeline] {
    static TIMELINES: PerVersion<Vec<Timeline>> = PerVersion::new();
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    TIMELINES.get_or_init(|| {
        plank_data::registry::registry_data("minecraft:timeline")
            .unwrap_or_default()
            .iter()
            .filter_map(|(id, json)| parse_timeline(id, &serde_json::from_str(json).ok()?))
            .collect()
    })
}

/// The timeline `id` (a full identifier).
pub fn timeline(id: &str) -> Option<&'static Timeline> {
    timelines().iter().find(|timeline| timeline.id == id)
}

/// A timeline from its registry JSON; tracks of attributes M9b does not read are skipped, and a
/// track of one it reads that does not parse drops the timeline's track (the data tests count
/// them).
pub fn parse_timeline(id: &str, json: &Json) -> Option<Timeline> {
    let clock = json.get("clock")?.as_str()?.to_owned();
    let period_ticks = json
        .get("period_ticks")
        .and_then(Json::as_i64)
        .and_then(|period| i32::try_from(period).ok());
    let tracks = json
        .get("tracks")
        .and_then(Json::as_object)
        .map_or_else(Vec::new, |tracks| {
            tracks
                .iter()
                .filter_map(|(attribute, track)| {
                    let definition = attributes::definition(attribute)?;
                    parse_track(definition.id, definition.kind, track, period_ticks)
                })
                .collect()
        });
    Some(Timeline {
        id: id.to_owned(),
        clock,
        period_ticks,
        tracks,
    })
}

/// One track: `keyframes` (`{ticks, value}`), the optional `ease` and `modifier`.
fn parse_track(
    attribute: &'static str,
    kind: Kind,
    json: &Json,
    period_ticks: Option<i32>,
) -> Option<Track> {
    let op = match json.get("modifier") {
        Some(name) => Op::parse(name.as_str()?)?,
        None => Op::Override,
    };
    if !op.allowed_for(kind) {
        return None;
    }
    let easing = match json.get("ease") {
        None => Easing::Linear,
        Some(ease) => parse_easing(ease)?,
    };
    let keyframes = json
        .get("keyframes")?
        .as_array()?
        .iter()
        .map(|keyframe| {
            let ticks = i32::try_from(keyframe.get("ticks")?.as_i64()?).ok()?;
            let argument = Argument::parse(kind, op, keyframe.get("value")?)?;
            Some((ticks, argument))
        })
        .collect::<Option<Vec<_>>>()?;
    Track::new(attribute, op, keyframes, easing, period_ticks)
}

/// `constant`, `linear` or `{"cubic_bezier": [x1, y1, x2, y2]}`.
fn parse_easing(json: &Json) -> Option<Easing> {
    if let Some(name) = json.as_str() {
        return match name {
            "constant" => Some(Easing::Constant),
            "linear" => Some(Easing::Linear),
            _ => None,
        };
    }
    let controls = json.get("cubic_bezier")?.as_array()?;
    let [x1, y1, x2, y2] = controls.as_slice() else {
        return None;
    };
    Some(Easing::CubicBezier(CubicBezier::new(
        json_f32(x1)?,
        json_f32(y1)?,
        json_f32(x2)?,
        json_f32(y2)?,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::attributes::{
        DEFINITIONS, EYEBLOSSOM_OPEN, SKY_LIGHT_LEVEL, SUN_ANGLE, TURTLE_EGG_HATCH_CHANCE,
    };

    fn float(argument: Argument) -> f32 {
        match argument {
            Argument::Float { value, .. } => value,
            other => panic!("not a float: {other:?}"),
        }
    }

    /// Every track of an attribute M9b reads parses (none is dropped), and the day timeline
    /// carries the four tracks the rules read.
    #[test]
    fn every_known_track_parses() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let raw = plank_data::registry::registry_data("minecraft:timeline").unwrap();
        let mut known = 0;
        for (_, json) in raw {
            let value: Json = serde_json::from_str(json).unwrap();
            if let Some(tracks) = value.get("tracks").and_then(Json::as_object) {
                known += tracks
                    .keys()
                    .filter(|attribute| DEFINITIONS.iter().any(|d| d.id == *attribute))
                    .count();
            }
        }
        let parsed: usize = timelines().iter().map(|t| t.tracks.len()).sum();
        assert_eq!(parsed, known);
        let day = timeline("minecraft:day").unwrap();
        assert_eq!(day.clock, "minecraft:overworld");
        assert_eq!(day.period_ticks, Some(24_000));
        for attribute in [
            SKY_LIGHT_LEVEL,
            SUN_ANGLE,
            EYEBLOSSOM_OPEN,
            TURTLE_EGG_HATCH_CHANCE,
        ] {
            assert!(day.track(attribute).is_some(), "{attribute}");
        }
        assert_eq!(day.track(SKY_LIGHT_LEVEL).unwrap().op, Op::Multiply);
        assert_eq!(
            day.track(TURTLE_EGG_HATCH_CHANCE).unwrap().easing,
            Easing::Constant
        );
    }

    /// The periodic wrap: the day's sky light factor between 22330 and 133 of the next day
    /// interpolates across the period boundary; the keyframes themselves are exact.
    #[test]
    fn timelines_follow_both_version_data_sets() {
        use plank_data::{GameVersion, game_data};

        let samples = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
            game_data::with_version(version, || {
                timelines()
                    .iter()
                    .map(|t| {
                        (
                            t.id.clone(),
                            t.clock.clone(),
                            t.period_ticks,
                            t.tracks.len(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
        });
        assert_eq!(samples[0], samples[1]);
        assert!(!samples[0].is_empty());
    }

    #[test]
    fn periodic_segments_wrap() {
        let track = timeline("minecraft:day")
            .unwrap()
            .track(SKY_LIGHT_LEVEL)
            .unwrap();
        assert_eq!(float(track.sample(133)), 1.0);
        assert_eq!(float(track.sample(6000)), 1.0);
        assert_eq!(float(track.sample(13_670)), 0.266_666_68);
        assert_eq!(float(track.sample(22_330)), 0.266_666_68);
        // A day later and a day earlier sample the same.
        assert_eq!(track.sample(1000), track.sample(25_000));
        assert_eq!(track.sample(1000), track.sample(-23_000));
        // Across the wrap: rising from 0.2667 at 22330 to 1 at 133 (+24000).
        let at = |t| float(track.sample(t));
        assert!(at(23_000) > 0.266_666_68 && at(23_000) < at(0));
        assert!(at(0) < at(100) && at(100) < 1.0);
    }

    #[test]
    fn easing_curves() {
        assert_eq!(Easing::Constant.apply(0.7), 0.0);
        assert_eq!(Easing::Linear.apply(0.7), 0.7);
        let ease = CubicBezier::new(0.362, 0.241, 0.638, 0.759);
        assert!(ease.apply(0.0).abs() < 1e-5);
        assert!((ease.apply(1.0) - 1.0).abs() < 1e-5);
        // Symmetric control points: the midpoint maps to itself.
        assert!((ease.apply(0.5) - 0.5).abs() < 1e-5);
        // A single keyframe is a constant track.
        let constant = Track::new(
            SKY_LIGHT_LEVEL,
            Op::Override,
            vec![(
                5,
                Argument::Float {
                    value: 3.0,
                    alpha: 1.0,
                },
            )],
            Easing::Linear,
            Some(100),
        )
        .unwrap();
        assert_eq!(float(constant.sample(0)), 3.0);
        assert_eq!(float(constant.sample(77)), 3.0);
        assert!(Track::new(SKY_LIGHT_LEVEL, Op::Override, vec![], Easing::Linear, None).is_none());
    }

    /// The Bezier solver bit for bit over 1001 fractions, hashed per curve. The curves
    /// reach the Newton exit, the flat-slope exit and the bisection, and any change of
    /// the iteration or of an evaluation order shows in the low bits.
    #[test]
    #[allow(clippy::cast_precision_loss, reason = "small integers")]
    fn bezier_solver_is_bit_exact() {
        let curves: [([f32; 4], u64); 6] = [
            ([0.25, 0.1, 0.25, 1.0], 0xfa12_c177_0ddd_5bd8),
            ([0.42, 0.0, 0.58, 1.0], 0xd387_c068_41e3_c91d),
            ([1.0, 0.0, 0.0, 1.0], 0x515f_a32d_b3a7_1695),
            ([0.0, 0.0, 0.0, 1.0], 0x0916_75cf_32d9_04ad),
            ([0.0, 1.5, 1.0, -0.5], 0xc9c3_f164_3acd_91d6),
            ([1.0, 0.5, 1.0, 0.5], 0xf7f2_5b63_897f_f3f3),
        ];
        for ([x1, y1, x2, y2], expected) in curves {
            let ease = CubicBezier::new(x1, y1, x2, y2);
            let mut hash = 0xcbf2_9ce4_8422_2325_u64;
            for step in 0..=1000_u16 {
                let value = ease.apply(f32::from(step) / 1000.0);
                hash = (hash ^ u64::from(value.to_bits())).wrapping_mul(0x0100_0000_01b3);
            }
            assert_eq!(hash, expected, "{x1} {y1} {x2} {y2}");
        }
    }

    /// Without a period: both ends hold their value, a shared tick belongs to the later
    /// keyframe, and the fraction is the tick offset over the segment span.
    #[test]
    fn unwrapped_track_picks_the_first_unfinished_segment() {
        let keyframe = |tick, value| (tick, Argument::Float { value, alpha: 1.0 });
        let track = |keyframes| {
            Track::new(
                SKY_LIGHT_LEVEL,
                Op::Override,
                keyframes,
                Easing::Linear,
                None,
            )
            .unwrap()
        };
        let steps = track(vec![
            keyframe(10, 1.0),
            keyframe(20, 3.0),
            keyframe(20, 7.0),
            keyframe(30, 9.0),
        ]);
        let expected = [
            (0, 1.0),
            (10, 1.0),
            (15, 2.0),
            (20, 7.0),
            (25, 8.0),
            (30, 9.0),
            (1000, 9.0),
        ];
        for (tick, value) in expected {
            assert_eq!(float(steps.sample(tick)), value, "{tick}");
        }
        let thirds = track(vec![keyframe(0, 0.1), keyframe(3, 0.7)]);
        assert_eq!(float(thirds.sample(1)).to_bits(), 0x3e99_9999);
        assert_eq!(float(thirds.sample(2)).to_bits(), 0x3eff_ffff);
    }
}
