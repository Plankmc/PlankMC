//! Every supported version's embedded data decodes completely (ADR 0030 amendment A1,
//! stage D1): each game version's worldgen registries compile into a generator with no unknown
//! node type and no unresolved registry name.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_data::game_data;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};

const SEED: i64 = 1_234_567_890;

#[test]
fn every_version_decodes_every_dimension() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut failures = Vec::new();
    for version in plank_data::game_version::ALL {
        game_data::with_version(version, || {
            for (name, spec) in [
                ("overworld", GeneratorSpec::overworld()),
                ("nether", GeneratorSpec::nether()),
                ("end", GeneratorSpec::end()),
            ] {
                let result = spec.and_then(|spec| NoiseChunkGenerator::new(SEED, spec));
                if let Err(error) = result {
                    failures.push(format!("{version} {name}: {error}"));
                }
            }
        });
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
