//! The climate probe's vectors (`tests/fixtures/26.3/m9b/climate_cases.txt`, D36; format in
//! the file's header): simplex samples, height-adjusted temperatures and precipitation, the
//! frozen modifier and the fuzzy zoom, each reproduced bit for bit.

use std::collections::HashMap;

use plank_types::BlockPos;

use super::biome_zoom::{hashed_seed, zoomed_cell};
use super::climate::{self, TemperatureModifier, biome_id};
use super::noise::{
    FROZEN_TEMPERATURE_LAYERS, biome_info_noise, frozen_temperature_noise, temperature_noise,
};
use crate::world::precipitation::Precipitation;

const FIXTURE: &str = include_str!("../../../../tests/fixtures/26.3/m9b/climate_cases.txt");

/// The records of one kind: each record's fields after its name, with the grid lines that
/// follow a `frozen` or `zoom` record.
fn records(kind: &str) -> Vec<(Vec<&'static str>, Vec<&'static str>)> {
    let lines: Vec<&'static str> = FIXTURE
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .collect();
    let mut out = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let mut fields = lines[index].split_whitespace();
        let name = fields.next().unwrap_or_default();
        let fields: Vec<&str> = fields.collect();
        index += 1;
        let rows = match name {
            "frozen" => fields[5].parse::<usize>().unwrap(),
            "zoom" => fields[6].parse::<usize>().unwrap(),
            _ => 0,
        };
        let grid = lines[index..index + rows].to_vec();
        index += rows;
        if name == kind {
            out.push((fields, grid));
        }
    }
    out
}

fn bits(text: &str) -> u32 {
    u32::from_str_radix(text, 16).unwrap()
}

fn number<T: std::str::FromStr>(text: &str) -> T
where
    T::Err: std::fmt::Debug,
{
    text.parse().unwrap()
}

fn biome(path: &str) -> u32 {
    biome_id(&format!("minecraft:{path}")).unwrap()
}

#[test]
fn simplex_matches_probe() {
    assert_eq!(records("version")[0].0, ["26.3"]);
    let layers = records("layer");
    assert_eq!(layers.len(), 3);
    for (fields, _) in &layers {
        let index: usize = number(fields[1]);
        let (frequency, amplitude) = FROZEN_TEMPERATURE_LAYERS[index];
        assert_eq!(number::<f64>(fields[2]).to_bits(), frequency.to_bits());
        assert_eq!(bits(fields[3]), amplitude.to_bits());
    }
    let mut counts = [0; 3];
    for (fields, _) in records("simplex") {
        let (x, y): (f64, f64) = (number(fields[1]), number(fields[2]));
        let expected = bits(fields[3]);
        match fields[0] {
            "1234" => {
                counts[0] += 1;
                assert_eq!(
                    temperature_noise().get(x, y).to_bits(),
                    expected,
                    "1234 at {x} {y}"
                );
            }
            "2345" => {
                counts[1] += 1;
                assert_eq!(
                    biome_info_noise().get(x, y).to_bits(),
                    expected,
                    "2345 at {x} {y}"
                );
            }
            "3456" => {
                counts[2] += 1;
                let stack = frozen_temperature_noise();
                assert_eq!(stack.get(x, y).to_bits(), expected, "3456 at {x} {y}");
                for (layer, (frequency, _)) in FROZEN_TEMPERATURE_LAYERS.iter().enumerate() {
                    let noise = stack.layer(layer).unwrap();
                    assert_eq!(
                        noise.get(x * frequency, y * frequency).to_bits(),
                        bits(fields[4 + layer]),
                        "3456 layer {layer} at {x} {y}"
                    );
                }
            }
            other => panic!("unknown seed {other}"),
        }
    }
    assert_eq!(counts, [80, 84, 80]);
}

#[test]
fn temperature_matches_probe() {
    let biomes = records("biome");
    assert_eq!(biomes.len(), 7);
    for (fields, _) in &biomes {
        let climate = climate::climate(biome(fields[0]));
        assert_eq!(
            climate.temperature.to_bits(),
            bits(fields[1]),
            "{}",
            fields[0]
        );
        let modifier = match fields[2] {
            "frozen" => TemperatureModifier::Frozen,
            _ => TemperatureModifier::None,
        };
        assert_eq!(climate.temperature_modifier, modifier, "{}", fields[0]);
        assert_eq!(
            climate.has_precipitation,
            fields[3] == "true",
            "{}",
            fields[0]
        );
    }
    let columns: Vec<(i32, i32)> = records("columns")[0]
        .0
        .iter()
        .map(|column| {
            let (x, z) = column.split_once(':').unwrap();
            (number(x), number(z))
        })
        .collect();
    // The probe asks for the precipitation through `Biome.getTemperature`, whose per-biome
    // cache is keyed by the position alone: the sea level -63 rows at the heights the sea level
    // 63 rows also visit (-64, 80, 160, 319) answer with the sea level 63 temperature. A server
    // has one sea level per level, so Plank leaves the cache out (D7); the test replays it to
    // read the probe's answers.
    let mut cache: HashMap<(u32, i32, i32, i32), f32> = HashMap::new();
    let mut replayed = 0;
    let temps = records("temp");
    assert_eq!(temps.len(), 140);
    for (fields, _) in temps {
        let id = biome(fields[0]);
        let (sea_level, y): (i32, i32) = (number(fields[1]), number(fields[2]));
        for (cell, &(x, z)) in fields[3..].iter().zip(&columns) {
            let pos = BlockPos::new(x, y, z);
            let (temperature, precipitation) = cell.split_once(':').unwrap();
            assert_eq!(
                climate::temperature(id, pos, sea_level).to_bits(),
                bits(temperature),
                "{} sea {sea_level} at {x} {y} {z}",
                fields[0]
            );
            let expected = match precipitation {
                "n" => Precipitation::None,
                "r" => Precipitation::Rain,
                _ => Precipitation::Snow,
            };
            let own = climate::temperature(id, pos, sea_level);
            let cached = *cache.entry((id, x, y, z)).or_insert(own);
            let through_cache = if !climate::climate(id).has_precipitation {
                Precipitation::None
            } else if cached >= climate::RAIN_TEMPERATURE {
                Precipitation::Rain
            } else {
                Precipitation::Snow
            };
            assert_eq!(
                through_cache, expected,
                "{} sea {sea_level} at {x} {y} {z}",
                fields[0]
            );
            if cached.to_bits() == own.to_bits() {
                assert_eq!(
                    climate::precipitation_at(id, pos, sea_level),
                    expected,
                    "{} sea {sea_level} at {x} {y} {z}",
                    fields[0]
                );
            } else {
                replayed += 1;
            }
        }
    }
    // At most the three shared heights above -64 (where both sea levels read the base
    // temperature) of the 7 biomes in 8 columns.
    assert!(replayed > 0 && replayed <= 3 * 7 * 8, "{replayed}");
}

#[test]
fn frozen_modifier_matches_probe() {
    let grids = records("frozen");
    assert_eq!(grids.len(), 2);
    let mut cells = 0;
    for (fields, rows) in grids {
        let base = f32::from_bits(bits(fields[0]));
        let (x0, z0, step): (i32, i32, i32) =
            (number(fields[1]), number(fields[2]), number(fields[3]));
        for (row, line) in (0..).zip(rows) {
            for (col, cell) in (0..).zip(line.chars()) {
                let (x, z) = (x0 + step * col, z0 + step * row);
                let expected = if cell == 'x' { 0.2f32 } else { base };
                assert_eq!(
                    climate::frozen_modifier(x, z, base).to_bits(),
                    expected.to_bits(),
                    "at {x} {z}"
                );
                cells += 1;
            }
        }
    }
    assert_eq!(cells, 64 * 64 + 32 * 32);
}

#[test]
fn biome_zoom_matches_probe() {
    let grids = records("zoom");
    assert_eq!(grids.len(), 6);
    let mut cells = 0;
    for (fields, rows) in grids {
        let seed: i64 = number(fields[0]);
        let hashed: i64 = number(fields[1]);
        assert_eq!(hashed_seed(seed), hashed, "seed {seed}");
        let (x0, y, z0): (i32, i32, i32) =
            (number(fields[2]), number(fields[3]), number(fields[4]));
        for (row, line) in (0..).zip(rows) {
            for (col, cell) in (0..).zip(line.chars()) {
                let (x, z) = (x0 + col, z0 + row);
                let (cx, cy, cz) = zoomed_cell(hashed, x, y, z);
                let digit =
                    4 * (cx - ((x - 2) >> 2)) + 2 * (cy - ((y - 2) >> 2)) + (cz - ((z - 2) >> 2));
                assert_eq!(
                    char::from_digit(u32::try_from(digit).unwrap(), 10).unwrap(),
                    cell,
                    "seed {seed} at {x} {y} {z}"
                );
                cells += 1;
            }
        }
    }
    assert_eq!(cells, 6 * 24 * 24);
}
