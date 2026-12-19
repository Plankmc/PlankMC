//! Tests of the environment attributes: the day timeline with weather against the S9 captures
//! (`reference/m9-research/spikes-m9b.md`, S9), the eyeblossom and turtle egg windows, the
//! nether's constant sky light and the biome layer of `increased_fire_burnout`.

#![allow(clippy::float_cmp)] // values are compared bit for bit against vanilla's f32 arithmetic

use plank_types::BlockPos;

use super::*;
use crate::environment::climate::biome_id;
use crate::world::memory::MemoryWorld;

/// The overworld's dimension facts.
fn overworld() -> &'static Dimension {
    plank_mojang::testing::install_registries().expect("official server jar");
    dimension("minecraft:overworld").unwrap()
}

/// The overworld's attributes with its clock at `t` under `weather`.
fn at(t: i64, weather: WeatherLevels) -> LevelAttributes {
    level_attributes(Some(overworld()), &|_| t, weather)
}

const CLEAR: WeatherLevels = WeatherLevels {
    rain_level: 0.0,
    thunder_level: 0.0,
};
const RAIN: WeatherLevels = WeatherLevels {
    rain_level: 1.0,
    thunder_level: 0.0,
};
const THUNDER: WeatherLevels = WeatherLevels {
    rain_level: 1.0,
    thunder_level: 1.0,
};

/// S9's sweep (Paper 26.3): clock t, the sun angle Paper's detectors imply (3 decimals), then
/// the powers of the normal and inverted detectors under open sky and under sky light 14 (DN,
/// DI, D14N, D14I) in clear weather, full rain and full thunder.
/// The four detectors' powers (DN, DI, D14N, D14I).
type Powers = [i32; 4];

const SWEEP: [(i64, f32, Powers, Powers, Powers); 52] = [
    (0, 282.374, [7, 0, 7, 1], [6, 3, 5, 4], [4, 6, 4, 7]),
    (133, 284.436, [7, 0, 7, 1], [6, 3, 5, 4], [5, 5, 4, 6]),
    (500, 290.058, [8, 0, 8, 1], [7, 3, 6, 4], [6, 5, 5, 6]),
    (1000, 297.546, [10, 0, 9, 1], [8, 3, 7, 4], [6, 5, 6, 6]),
    (1500, 304.835, [11, 0, 10, 1], [9, 3, 8, 4], [7, 5, 6, 6]),
    (2000, 311.913, [12, 0, 11, 1], [9, 3, 9, 4], [8, 5, 7, 6]),
    (2500, 318.770, [13, 0, 12, 1], [10, 3, 9, 4], [8, 5, 8, 6]),
    (3000, 325.401, [13, 0, 12, 1], [11, 3, 10, 4], [9, 5, 8, 6]),
    (3500, 331.793, [14, 0, 13, 1], [11, 3, 10, 4], [9, 5, 8, 6]),
    (4000, 337.942, [14, 0, 13, 1], [11, 3, 10, 4], [10, 5, 9, 6]),
    (4500, 343.841, [15, 0, 14, 1], [12, 3, 11, 4], [10, 5, 9, 6]),
    (5000, 349.487, [15, 0, 14, 1], [12, 3, 11, 4], [10, 5, 9, 6]),
    (5500, 354.875, [15, 0, 14, 1], [12, 3, 11, 4], [10, 5, 9, 6]),
    (6000, 0.000, [15, 0, 14, 1], [12, 3, 11, 4], [10, 5, 9, 6]),
    (6500, 5.125, [15, 0, 14, 1], [12, 3, 11, 4], [10, 5, 9, 6]),
    (7000, 10.513, [15, 0, 14, 1], [12, 3, 11, 4], [10, 5, 9, 6]),
    (7500, 16.159, [15, 0, 14, 1], [12, 3, 11, 4], [10, 5, 9, 6]),
    (8000, 22.058, [14, 0, 13, 1], [11, 3, 10, 4], [10, 5, 9, 6]),
    (8500, 28.207, [14, 0, 13, 1], [11, 3, 10, 4], [9, 5, 8, 6]),
    (9000, 34.599, [13, 0, 12, 1], [11, 3, 10, 4], [9, 5, 8, 6]),
    (9500, 41.230, [13, 0, 12, 1], [10, 3, 9, 4], [8, 5, 8, 6]),
    (10000, 48.087, [12, 0, 11, 1], [9, 3, 9, 4], [8, 5, 7, 6]),
    (10500, 55.165, [11, 0, 10, 1], [9, 3, 8, 4], [7, 5, 6, 6]),
    (11000, 62.454, [10, 0, 9, 1], [8, 3, 7, 4], [6, 5, 6, 6]),
    (11500, 69.942, [8, 0, 8, 1], [7, 3, 6, 4], [6, 5, 5, 6]),
    (11867, 75.564, [7, 0, 7, 1], [6, 3, 5, 4], [5, 5, 4, 6]),
    (12000, 77.626, [7, 0, 7, 1], [6, 3, 5, 4], [4, 6, 4, 7]),
    (12500, 85.489, [4, 3, 4, 4], [3, 6, 3, 7], [3, 7, 3, 8]),
    (13000, 93.521, [2, 6, 2, 7], [2, 8, 2, 9], [2, 9, 1, 10]),
    (
        13500,
        101.709,
        [1, 9, 1, 10],
        [1, 10, 1, 11],
        [1, 10, 1, 11],
    ),
    (
        13670,
        104.526,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        14000,
        110.039,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        14500,
        118.497,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        15000,
        127.068,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        15500,
        135.737,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        16000,
        144.490,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        16500,
        153.309,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        17000,
        162.178,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        17500,
        171.080,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        18000,
        180.000,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        18500,
        188.920,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        19000,
        197.822,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        19500,
        206.691,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        20000,
        215.510,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        20500,
        224.263,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        21000,
        232.932,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        21500,
        241.503,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        22000,
        249.961,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        22330,
        255.474,
        [0, 11, 0, 12],
        [0, 11, 0, 12],
        [0, 11, 0, 12],
    ),
    (
        22500,
        258.291,
        [1, 9, 1, 10],
        [1, 10, 1, 11],
        [1, 10, 1, 11],
    ),
    (23000, 266.479, [2, 6, 2, 7], [2, 8, 2, 9], [2, 9, 1, 10]),
    (23500, 274.511, [4, 3, 4, 4], [3, 6, 3, 7], [3, 7, 3, 8]),
];

/// The table cosine (`Mth.cos`) the daylight detector reads.
fn table_cos(x: f32) -> f32 {
    crate::util::mth::cos(x)
}

/// A daylight detector's power under sky light `sky` (D31's formula, as S9 checked it): the
/// effective sky brightness; inverted 15 − it; else scaled by the cosine of the sun angle eased
/// 20 % toward 0 or 2π, rounded.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn detector(sky: i32, attributes: LevelAttributes, inverted: bool) -> i32 {
    let mut target = (sky - attributes.sky_darken).max(0);
    if inverted {
        target = 15 - target;
    } else if target > 0 {
        let mut angle = attributes.sun_angle * (std::f32::consts::PI / 180.0);
        let toward = if angle < std::f32::consts::PI {
            0.0
        } else {
            std::f32::consts::TAU
        };
        angle += (toward - angle) * 0.2;
        target = (target as f32 * table_cos(angle) + 0.5).floor() as i32;
    }
    target.clamp(0, 15)
}

/// `sky_light_level` along the day in clear weather: 15 between the day keyframes, 15 ×
/// 0.26666668 (4.0 in `f32`) between the night ones, linear in between and across the period.
#[test]
fn sky_light_level_along_day() {
    let level = |t| at(t, CLEAR).sky_light_level;
    // Linear between two keyframes, as an independent check of the segment arithmetic.
    #[allow(clippy::cast_precision_loss)]
    let between = |t: i64, from: (i64, f32), to: (i64, f32)| {
        let alpha = (t - from.0) as f32 / (to.0 - from.0) as f32;
        15.0 * (from.1 + alpha * (to.1 - from.1))
    };
    let night = 0.266_666_68f32;
    assert_eq!(level(0), between(24_000, (22_330, night), (24_133, 1.0)));
    assert_eq!(level(133), 15.0);
    assert_eq!(level(6000), 15.0);
    assert_eq!(level(11_867), 15.0);
    assert_eq!(
        level(12_000),
        between(12_000, (11_867, 1.0), (13_670, night))
    );
    assert_eq!(level(13_670), 4.0);
    assert_eq!(level(18_000), 4.0);
    assert_eq!(level(22_330), 4.0);
    assert_eq!(
        level(23_999),
        between(23_999, (22_330, night), (24_133, 1.0))
    );
    let darken = |t| at(t, CLEAR).sky_darken;
    assert_eq!(
        [0, 133, 6000, 11_867, 12_000, 13_670, 18_000, 22_330, 23_999].map(darken),
        [0, 0, 0, 0, 0, 11, 11, 11, 0]
    );
    // S9: the 0 → 1 edge of the dusk segment lies between 12030 and 12031.
    assert_eq!((darken(12_030), darken(12_031)), (0, 1));
    // Days repeat.
    assert_eq!(level(30_000 + 24_000 * 7), level(6000));
}

/// The sky darkening across S9's sweep under clear weather, full rain and full thunder: the
/// inverted detectors (DI = darkening, D14I = 15 − max(14 − darkening, 0)) and, with the sun
/// angle, the normal ones, 624 readings; then the noon ramp edges of rain and thunder.
#[test]
fn sky_darken_clear_rain_thunder() {
    for (t, _, clear, rain, thunder) in SWEEP {
        for (weather, expected, name) in [
            (CLEAR, clear, "clear"),
            (RAIN, rain, "rain"),
            (THUNDER, thunder, "thunder"),
        ] {
            let attributes = at(t, weather);
            let powers = [
                detector(15, attributes, false),
                detector(15, attributes, true),
                detector(14, attributes, false),
                detector(14, attributes, true),
            ];
            assert_eq!(powers, expected, "t {t} {name}");
            assert_eq!(attributes.sky_darken, expected[1], "t {t} {name}");
        }
    }
    // Pinned values: clear 0 by day and 11 by night; noon 3 under rain and 5 under thunder;
    // the night stays 11.
    assert_eq!(at(6000, RAIN).sky_darken, 3);
    assert_eq!(at(6000, THUNDER).sky_darken, 5);
    assert_eq!(at(18_000, THUNDER).sky_darken, 11);
    // The ramps: the levels clients receive are float sums of 0.01 steps (S9, S9b).
    let ramp = |steps: u32| (0..steps).fold(0.0f32, |level, _| (level + 0.01).clamp(0.0, 1.0));
    let noon = |rain: f32, thunder: f32| {
        at(
            6000,
            WeatherLevels {
                rain_level: rain,
                thunder_level: thunder * rain,
            },
        )
        .sky_darken
    };
    let rain_edges = [
        (29, 0),
        (30, 1),
        (58, 1),
        (59, 2),
        (87, 2),
        (88, 3),
        (105, 3),
    ];
    for (steps, darken) in rain_edges {
        assert_eq!(noon(ramp(steps), 0.0), darken, "rain step {steps}");
    }
    assert_eq!(ramp(30), 0.299_999_98);
    assert_eq!(ramp(105), 1.0);
    let thunder_edges = [(42, 3), (43, 4), (78, 4), (79, 5), (105, 5)];
    for (steps, darken) in thunder_edges {
        assert_eq!(noon(1.0, ramp(steps)), darken, "thunder step {steps}");
    }
}

/// The sun angle: 0 at noon, the cubic Bézier from (6000, 0) to (30000, 360) with the period's
/// wrap, matching S9's readings to their printed precision.
#[test]
fn sun_angle_vectors() {
    for (t, expected, ..) in SWEEP {
        let angle = at(t, CLEAR).sun_angle;
        assert!(
            (angle - expected).abs() < 5e-4,
            "t {t}: {angle} vs {expected}"
        );
    }
    assert_eq!(at(6000, CLEAR).sun_angle, 0.0);
    assert_eq!(at(6000 + 24_000 * 3, CLEAR).sun_angle, 0.0);
    // Weather does not touch it.
    assert_eq!(at(1000, THUNDER).sun_angle, at(1000, CLEAR).sun_angle);
}

/// `eyeblossom_open`: open from 12600 (inclusive) to 23401 (exclusive) in the overworld,
/// neither where the dimension has no day timeline.
#[test]
fn eyeblossom_open_window() {
    let open = |t| at(t, CLEAR).eyeblossom_open;
    assert_eq!(open(12_599), Some(false));
    assert_eq!(open(12_600), Some(true));
    assert_eq!(open(18_000), Some(true));
    assert_eq!(open(23_400), Some(true));
    assert_eq!(open(23_401), Some(false));
    assert_eq!(open(23_500), Some(false));
    assert_eq!(open(0), Some(false));
    assert_eq!(open(24_000 + 12_600), Some(true));
    let nether = level_attributes(dimension("minecraft:the_nether"), &|_| 18_000, CLEAR);
    assert_eq!(nether.eyeblossom_open, None);
    let end = level_attributes(dimension("minecraft:the_end"), &|_| 18_000, CLEAR);
    assert_eq!(end.eyeblossom_open, None);
}

/// `turtle_egg_hatch_chance`: the day track's `maximum` with constant easing lifts the default
/// 0.002 to 1 from 21062 (inclusive) to 21905 (exclusive).
#[test]
fn turtle_chance_maximum_modifier() {
    let chance = |t| at(t, CLEAR).turtle_egg_hatch_chance;
    assert_eq!(chance(0), 0.002);
    assert_eq!(chance(21_061), 0.002);
    assert_eq!(chance(21_062), 1.0);
    assert_eq!(chance(21_500), 1.0);
    assert_eq!(chance(21_904), 1.0);
    assert_eq!(chance(21_905), 0.002);
    assert_eq!(chance(23_999), 0.002);
    // The modifier keeps the larger value: a track below the default changes nothing.
    let lower = apply(
        Op::Maximum,
        Value::Float(0.002),
        Argument::Float {
            value: 0.001,
            alpha: 1.0,
        },
    );
    assert_eq!(lower, Value::Float(0.002));
    // Without the day timeline the default stays.
    let nether = level_attributes(dimension("minecraft:the_nether"), &|_| 21_500, CLEAR);
    assert_eq!(nether.turtle_egg_hatch_chance, 0.002);
}

/// The nether's sky light level comes from its dimension type's constant map (4, darkening 11
/// at any time, no weather); the end keeps the default 15 and never has weather; the fluid
/// attributes agree with the generated dimension table.
#[test]
fn nether_sky_light_from_dimension() {
    let nether = dimension("minecraft:the_nether").unwrap();
    for t in [0, 6000, 18_000] {
        let attributes = level_attributes(Some(nether), &|_| t, THUNDER);
        assert_eq!(attributes.sky_light_level, 4.0);
        assert_eq!(attributes.sky_darken, 11);
        assert_eq!(attributes.sun_angle, 0.0);
    }
    assert!(!nether.can_have_weather());
    assert!(!nether.has_skylight);
    assert_eq!(nether.infiniburn, "minecraft:infiniburn_nether");
    let end = dimension("minecraft:the_end").unwrap();
    assert!(!end.can_have_weather());
    let end_values = level_attributes(Some(end), &|_| 18_000, THUNDER);
    assert_eq!(
        (end_values.sky_light_level, end_values.sky_darken),
        (15.0, 0)
    );
    assert!(overworld().can_have_weather());
    assert!(
        !dimension("minecraft:overworld_caves")
            .unwrap()
            .can_have_weather()
    );
    for dimension in dimensions() {
        let generated = plank_data::dimension::dimension_type(&dimension.name).unwrap();
        let values = level_attributes(Some(dimension), &|_| 0, CLEAR);
        assert_eq!(values.fast_lava, generated.fast_lava, "{}", dimension.name);
        assert_eq!(
            values.water_evaporates, generated.water_evaporates,
            "{}",
            dimension.name
        );
        assert_eq!(dimension.has_skylight, generated.has_skylight);
        assert_eq!(dimension.has_ceiling, generated.has_ceiling);
    }
    // The overworld's timelines: its tag in tag order.
    let ids: Vec<&str> = overworld()
        .timelines
        .iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "minecraft:villager_schedule",
            "minecraft:day",
            "minecraft:moon",
            "minecraft:early_game"
        ]
    );
    // An unknown dimension answers the defaults.
    let unknown = level_attributes(None, &|_| 18_000, THUNDER);
    assert_eq!((unknown.sky_darken, unknown.eyeblossom_open), (0, None));
}

/// `increased_fire_burnout` comes from the biome at the position: the eight burnout biomes of
/// 26.3 (jungles, swamps, peaks, snowy slopes, mushroom fields) answer true.
#[test]
fn fire_burnout_by_biome() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut burnout: Vec<&str> = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .entries
        .iter()
        .copied()
        .filter(|name| biome_increased_fire_burnout(biome_id(name).unwrap()))
        .collect();
    burnout.sort_unstable();
    assert_eq!(
        burnout,
        [
            "minecraft:bamboo_jungle",
            "minecraft:frozen_peaks",
            "minecraft:jagged_peaks",
            "minecraft:jungle",
            "minecraft:mangrove_swamp",
            "minecraft:mushroom_fields",
            "minecraft:snowy_slopes",
            "minecraft:swamp"
        ]
    );
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(3, 64, 3);
    world.fill_biome(biome_id("minecraft:jungle").unwrap());
    world.put(pos, 0);
    assert!(increased_fire_burnout(&world, pos));
    world.fill_biome(biome_id("minecraft:plains").unwrap());
    assert!(!increased_fire_burnout(&world, pos));
}

/// 26.4's `EnvironmentAttributeSystem.BiomeLayer` asks the block: one jungle block reads
/// jungle even though the noise cell around it (its lowest block) is plains.
#[test]
fn fire_burnout_reads_the_block_in_26_4() {
    use plank_data::GameVersion;
    use plank_types::ChunkPos;
    use plank_world::Chunk;

    plank_data::game_data::with_version(GameVersion::V26_4, || {
        let jungle = biome_id("minecraft:jungle").unwrap();
        let plains = biome_id("minecraft:plains").unwrap();
        // The block values differ, else the test proves nothing.
        assert_ne!(
            biome_increased_fire_burnout(jungle),
            biome_increased_fire_burnout(plains)
        );
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let mut world = MemoryWorld::new();
        world.insert_chunk(Chunk::empty_for(
            GameVersion::V26_4,
            ChunkPos::new(0, 0),
            dimension,
            plains,
        ));
        // (9, 9, 9) is in the cell whose lowest block is (8, 8, 8), still plains.
        let pos = BlockPos::new(9, 9, 9);
        world.set_biome(pos, jungle);
        assert!(increased_fire_burnout(&world, pos));
        assert_eq!(
            crate::environment::biome_zoom::noise_biome(&world, 2, 2, 2),
            plains
        );
    });
}

/// The facts the snapshot relies on: among the attributes M9b reads, only
/// `increased_fire_burnout` comes from biomes, and no dimension type or timeline sets it.
#[test]
fn only_fire_burnout_from_biomes() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let biome_count = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .len();
    for definition in &DEFINITIONS {
        let from_biomes = (0..biome_count)
            .any(|biome| biome_entry(u32::try_from(biome).unwrap(), definition.id).is_some());
        assert_eq!(
            from_biomes,
            definition.id == INCREASED_FIRE_BURNOUT,
            "{}",
            definition.id
        );
    }
    for dimension in dimensions() {
        assert!(dimension.constant(INCREASED_FIRE_BURNOUT).is_none());
        assert!(
            dimension
                .timelines
                .iter()
                .all(|t| t.track(INCREASED_FIRE_BURNOUT).is_none())
        );
    }
}

/// Modifier arithmetic and parsing: both entry forms, the alpha blend and the boolean
/// operations, and the clamp of ranged floats.
#[test]
fn modifiers_and_entries() {
    let kind = definition(SKY_LIGHT_LEVEL).unwrap().kind;
    let plain = parse_entry(kind, &serde_json::json!(4.0)).unwrap();
    assert_eq!(
        apply(plain.0, Value::Float(15.0), plain.1),
        Value::Float(4.0)
    );
    let blend = parse_entry(
        kind,
        &serde_json::json!({"modifier": "alpha_blend", "argument": {"value": 4.0, "alpha": 0.5}}),
    )
    .unwrap();
    assert_eq!(
        apply(blend.0, Value::Float(14.0), blend.1),
        Value::Float(9.0)
    );
    assert!(
        parse_entry(
            kind,
            &serde_json::json!({"modifier": "or", "argument": true})
        )
        .is_none()
    );
    let bools = Kind::Bool { default: false };
    let xor = parse_entry(
        bools,
        &serde_json::json!({"modifier": "xor", "argument": true}),
    )
    .unwrap();
    assert_eq!(apply(xor.0, Value::Bool(true), xor.1), Value::Bool(false));
    let tri = parse_entry(Kind::TriState, &serde_json::json!("default")).unwrap();
    assert_eq!(
        apply(tri.0, Value::TriState(Some(true)), tri.1),
        Value::TriState(None)
    );
    let sky = definition(SKY_LIGHT_LEVEL).unwrap();
    assert_eq!(sky.sanitize(Value::Float(17.0)), Value::Float(15.0));
    assert_eq!(sky.sanitize(Value::Float(-1.0)), Value::Float(0.0));
    assert_eq!(sky.sanitize(Value::Float(7.5)), Value::Float(7.5));
    // The weather layer with no weight leaves the value alone.
    assert_eq!(weather_layer(11.0, CLEAR), 11.0);
}

/// Piglins and hoglins zombify everywhere but in the nether: the attribute must be defined, or
/// the environment falls back to "zombify" in every dimension.
#[test]
fn piglins_zombify_is_false_only_in_the_nether() {
    let definition = definition(PIGLINS_ZOMBIFY).expect("piglins_zombify is defined");
    let value = |name: &str| {
        dimension_value(
            dimension(name),
            definition,
            &|_| 0,
            WeatherLevels::default(),
        )
        .as_bool(true)
    };
    assert!(!value("minecraft:the_nether"));
    assert!(value("minecraft:overworld"));
    assert!(value("minecraft:the_end"));
}
