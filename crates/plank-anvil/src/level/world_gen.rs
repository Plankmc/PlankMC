//! The seed and the overworld generator stored in `world_gen_settings` (R53), and the settings
//! a new world stores (R55).
//!
//! Reading is lenient where vanilla's codecs are lenient and never refuses a start because of
//! the generator's content: anything Plank cannot build reads as
//! [`StoredGenerator::Other`], and the composition root then serves missing chunks empty
//! instead of guessing (§5). Only a missing seed or a missing overworld entry is an error,
//! since without them the world cannot be identified at all.

use plank_nbt::{Compound, Tag};
use plank_ports::{FlatLayerSpec, FlatSettings, StoredGenerator};
use plank_types::Identifier;

/// The overworld's level stem key.
const OVERWORLD: &str = "minecraft:overworld";

/// The tallest a superflat layer stack may be (`DimensionType.Y_SIZE`): vanilla's
/// `FlatLayerInfo` and `FlatLevelGeneratorSettings.validateHeight` reject anything taller.
const MAX_FLAT_HEIGHT: i64 = 4064;

/// Reads the seed and the overworld generator from a `world_gen_settings` document's `data`.
/// `Err` only for a missing seed or overworld entry; anything else Plank cannot build reads
/// as [`StoredGenerator::Other`].
///
/// * The seed is `data.seed` (any numeric tag, like `Codec.LONG`).
/// * The generator is `dimensions."minecraft:overworld".generator` (a key spelled without the
///   namespace counts, as vanilla's identifier codec reads it):
///   * `minecraft:flat` reads `layers` (`{block, height}`), `biome` (default plains),
///     `features` and `lakes` (default false), `structure_overrides` (a string or a list;
///     absent or unreadable means all structure sets) and `data.generate_structures` (default
///     true);
///   * `minecraft:noise` gives `Noise{settings: Some(id)}`, or `None` when the settings are an
///     inline compound, with `data.generate_structures` (default true);
///   * any other type, or a generator compound that does not decode, gives `Other{kind}`.
pub fn parse_world_gen_settings(data: &Compound) -> Result<(i64, StoredGenerator), String> {
    let seed = data
        .long("seed")
        .ok_or_else(|| "world_gen_settings has no numeric seed".to_owned())?;
    let stem = data
        .compound("dimensions")
        .and_then(overworld_stem)
        .ok_or_else(|| format!("world_gen_settings has no {OVERWORLD} dimension"))?;
    let generate_structures = data.boolean("generate_structures").unwrap_or(true);
    let generator = match stem {
        Tag::Compound(stem) => parse_stem(stem, generate_structures),
        _ => malformed(OVERWORLD, "the dimension entry is not a compound"),
    };
    Ok((seed, generator))
}

/// The `world_gen_settings` `data` of a new world, exactly as Paper writes it (R55): the seed,
/// `generate_structures` and `bonus_chest` off, the overworld as superflat with `flat`, and the
/// nether and end as vanilla's noise generators (constants, so Paper opens them unchanged).
///
/// `generate_structures` is always stored as `0b`, whatever `flat.generate_structures` says:
/// Plank never stores settings it cannot reproduce (decision 17).
pub fn world_gen_settings_for_new_world(seed: i64, flat: &FlatSettings) -> Compound {
    world_gen_settings_with_overworld(seed, flat_generator(flat))
}

/// The `world_gen_settings` `data` of a new `level-type=normal` world: like
/// [`world_gen_settings_for_new_world`], with vanilla's noise overworld (the
/// `minecraft:overworld` settings and multi-noise preset) and `generate_structures` as given
/// (`server.properties` `generate-structures`, M12 layer 7: Plank generates the overworld's
/// structures).
pub fn world_gen_settings_for_new_normal_world(seed: i64, generate_structures: bool) -> Compound {
    let overworld = Compound::new()
        .with("type", "minecraft:noise")
        .with(
            "biome_source",
            Compound::new()
                .with("type", "minecraft:multi_noise")
                .with("preset", OVERWORLD),
        )
        .with("settings", OVERWORLD);
    let mut data = world_gen_settings_with_overworld(seed, overworld);
    data.insert("generate_structures", generate_structures);
    data
}

fn world_gen_settings_with_overworld(seed: i64, overworld: Compound) -> Compound {
    let nether = Compound::new()
        .with("type", "minecraft:noise")
        .with(
            "biome_source",
            Compound::new()
                .with("type", "minecraft:multi_noise")
                .with("preset", "minecraft:nether"),
        )
        .with("settings", "minecraft:nether");
    let end = Compound::new()
        .with("type", "minecraft:noise")
        .with(
            "biome_source",
            Compound::new().with("type", "minecraft:the_end"),
        )
        .with("settings", "minecraft:end");
    let dimensions = Compound::new()
        .with(OVERWORLD, level_stem(OVERWORLD, overworld))
        .with(
            "minecraft:the_nether",
            level_stem("minecraft:the_nether", nether),
        )
        .with("minecraft:the_end", level_stem("minecraft:the_end", end));
    Compound::new()
        .with("seed", seed)
        .with("generate_structures", false)
        .with("bonus_chest", false)
        .with("dimensions", dimensions)
}

/// A level stem: its dimension type and generator.
fn level_stem(dimension_type: &str, generator: Compound) -> Compound {
    Compound::new()
        .with("type", dimension_type)
        .with("generator", generator)
}

/// A `minecraft:flat` generator compound with `flat`'s settings.
fn flat_generator(flat: &FlatSettings) -> Compound {
    let layers = flat
        .layers
        .iter()
        .map(|layer| {
            Tag::Compound(
                Compound::new()
                    .with("block", layer.block.as_str())
                    .with("height", i32::try_from(layer.height).unwrap_or(i32::MAX)),
            )
        })
        .collect();
    let mut settings = Compound::new()
        .with("layers", Tag::List(layers))
        .with("biome", flat.biome.as_str())
        .with("features", flat.features)
        .with("lakes", flat.lakes);
    if let Some(overrides) = &flat.structure_overrides {
        let overrides = overrides.iter().map(|s| Tag::from(s.as_str())).collect();
        settings.insert("structure_overrides", Tag::List(overrides));
    }
    Compound::new()
        .with("type", "minecraft:flat")
        .with("settings", settings)
}

/// The overworld entry of `dimensions`, under `minecraft:overworld` or any key that parses
/// to it.
fn overworld_stem(dimensions: &Compound) -> Option<&Tag> {
    dimensions.get(OVERWORLD).or_else(|| {
        dimensions
            .iter()
            .find(|(key, _)| normalized(key).as_deref() == Some(OVERWORLD))
            .map(|(_, value)| value)
    })
}

/// Decodes a level stem's generator.
fn parse_stem(stem: &Compound, generate_structures: bool) -> StoredGenerator {
    let Some(generator) = stem.compound("generator") else {
        return malformed(OVERWORLD, "no generator compound");
    };
    let Some(kind) = generator.string("type") else {
        return malformed(OVERWORLD, "the generator has no type");
    };
    let Some(kind) = normalized(kind) else {
        return malformed(kind, "the generator type is not a valid identifier");
    };
    let parsed = match kind.as_str() {
        "minecraft:flat" => parse_flat(generator, generate_structures).map(StoredGenerator::Flat),
        "minecraft:noise" => parse_noise(generator, generate_structures),
        _ => return StoredGenerator::Other { kind },
    };
    parsed.unwrap_or_else(|why| malformed(&kind, &why))
}

/// Decodes `minecraft:flat` settings (vanilla `FlatLevelGeneratorSettings.CODEC`).
fn parse_flat(generator: &Compound, generate_structures: bool) -> Result<FlatSettings, String> {
    let settings = generator
        .compound("settings")
        .ok_or("no settings compound")?;
    let layers = settings.list("layers").ok_or("no layers list")?;
    let mut total = 0i64;
    let mut specs = Vec::with_capacity(layers.len());
    for (index, layer) in layers.iter().enumerate() {
        let spec = layer
            .as_compound()
            .and_then(parse_layer)
            .ok_or_else(|| format!("layer {index} is not a valid {{block, height}} compound"))?;
        total += i64::from(spec.height);
        specs.push(spec);
    }
    if total > MAX_FLAT_HEIGHT {
        return Err(format!(
            "the layers are {total} blocks tall, more than {MAX_FLAT_HEIGHT}"
        ));
    }
    // `biome` and `structure_overrides` are lenient optional fields: a value that does not
    // decode is the same as no value.
    let biome = settings
        .string("biome")
        .map_or_else(|| "minecraft:plains".to_owned(), str::to_owned);
    let structure_overrides = match settings.get("structure_overrides") {
        Some(Tag::String(set)) => Some(vec![set.clone()]),
        Some(Tag::List(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect(),
        _ => None,
    };
    Ok(FlatSettings {
        layers: specs,
        biome,
        features: settings.boolean("features").unwrap_or(false),
        lakes: settings.boolean("lakes").unwrap_or(false),
        structure_overrides,
        generate_structures,
    })
}

/// One `{block, height}` layer; the block name is kept as stored (an unknown block is the
/// generator's concern), the height must be in `0..=4064`.
fn parse_layer(layer: &Compound) -> Option<FlatLayerSpec> {
    let block = layer.string("block")?;
    let height = layer.get("height")?.to_int()?;
    if !(0..=MAX_FLAT_HEIGHT).contains(&i64::from(height)) {
        return None;
    }
    Some(FlatLayerSpec::new(block, u32::try_from(height).ok()?))
}

/// Decodes `minecraft:noise` (vanilla `NoiseBasedChunkGenerator.CODEC`): a biome source and
/// settings given by id or inline.
fn parse_noise(generator: &Compound, generate_structures: bool) -> Result<StoredGenerator, String> {
    if generator.compound("biome_source").is_none() {
        return Err("no biome_source compound".to_owned());
    }
    match generator.get("settings") {
        Some(Tag::String(id)) => normalized(id)
            .map(|id| StoredGenerator::Noise {
                settings: Some(id),
                generate_structures,
            })
            .ok_or_else(|| format!("the settings id '{id}' is not a valid identifier")),
        Some(Tag::Compound(_)) => Ok(StoredGenerator::Noise {
            settings: None,
            generate_structures,
        }),
        Some(_) => Err("the settings are neither an id nor a compound".to_owned()),
        None => Err("no settings".to_owned()),
    }
}

/// `Other` for a generator compound that does not decode, naming what was wrong.
fn malformed(kind: &str, why: &str) -> StoredGenerator {
    StoredGenerator::Other {
        kind: format!("{kind} (malformed: {why})"),
    }
}

/// `text` as a full identifier (`minecraft:` added when the namespace is omitted), or `None`
/// when it is not a valid identifier.
fn normalized(text: &str) -> Option<String> {
    Identifier::parse(text)
        .ok()
        .map(|id| id.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_with(generator: Compound) -> Compound {
        Compound::new().with("seed", 42i64).with(
            "dimensions",
            Compound::new().with(
                OVERWORLD,
                Compound::new()
                    .with("type", OVERWORLD)
                    .with("generator", generator),
            ),
        )
    }

    fn flat(settings: Compound) -> Compound {
        Compound::new()
            .with("type", "minecraft:flat")
            .with("settings", settings)
    }

    fn layer(block: &str, height: impl Into<Tag>) -> Tag {
        Tag::Compound(Compound::new().with("block", block).with("height", height))
    }

    fn generator_of(data: &Compound) -> StoredGenerator {
        parse_world_gen_settings(data).unwrap().1
    }

    fn other_kind(generator: StoredGenerator) -> String {
        match generator {
            StoredGenerator::Other { kind } => kind,
            other => panic!("expected Other, got {other:?}"),
        }
    }

    #[test]
    fn new_world_settings_read_back_as_the_given_flat_settings() {
        let classic = FlatSettings::classic();
        let data = world_gen_settings_for_new_world(7, &classic);
        assert_eq!(
            parse_world_gen_settings(&data),
            Ok((7, StoredGenerator::Flat(classic)))
        );
    }

    #[test]
    fn new_normal_world_settings_read_back_as_the_noise_overworld() {
        for generate_structures in [true, false] {
            let data = world_gen_settings_for_new_normal_world(-5, generate_structures);
            assert_eq!(
                data.get("generate_structures"),
                Some(&Tag::Byte(i8::from(generate_structures)))
            );
            assert_eq!(
                parse_world_gen_settings(&data),
                Ok((
                    -5,
                    StoredGenerator::Noise {
                        settings: Some("minecraft:overworld".to_owned()),
                        generate_structures,
                    }
                ))
            );
        }
    }

    #[test]
    fn new_world_settings_never_enable_structures() {
        let mut settings = FlatSettings::classic();
        settings.generate_structures = true;
        settings.features = true;
        settings.structure_overrides = None;
        let data = world_gen_settings_for_new_world(1, &settings);
        assert_eq!(data.get("generate_structures"), Some(&Tag::Byte(0)));
        let (_, generator) = parse_world_gen_settings(&data).unwrap();
        let StoredGenerator::Flat(read) = generator else {
            panic!("expected a flat generator");
        };
        assert!(!read.generate_structures);
        assert!(read.features);
        assert_eq!(read.structure_overrides, None);
    }

    #[test]
    fn missing_seed_or_overworld_is_an_error() {
        let no_seed = data_with(flat(Compound::new())).with("seed", "1");
        assert!(parse_world_gen_settings(&no_seed).is_err());
        let mut missing_seed = data_with(flat(Compound::new()));
        missing_seed.remove("seed");
        assert!(
            parse_world_gen_settings(&missing_seed)
                .unwrap_err()
                .contains("seed")
        );
        let no_overworld = Compound::new()
            .with("seed", 1i64)
            .with("dimensions", Compound::new());
        assert!(
            parse_world_gen_settings(&no_overworld)
                .unwrap_err()
                .contains("minecraft:overworld")
        );
        let no_dimensions = Compound::new().with("seed", 1i64);
        assert!(parse_world_gen_settings(&no_dimensions).is_err());
    }

    #[test]
    fn the_seed_is_read_leniently_and_the_overworld_key_may_omit_the_namespace() {
        let mut data = world_gen_settings_for_new_world(9, &FlatSettings::classic());
        data.insert("seed", 9i32);
        let dimensions = data.compound_mut("dimensions").unwrap();
        let overworld = dimensions.remove(OVERWORLD).unwrap();
        dimensions.insert("overworld", overworld);
        let (seed, generator) = parse_world_gen_settings(&data).unwrap();
        assert_eq!(seed, 9);
        assert!(matches!(generator, StoredGenerator::Flat(_)));
    }

    #[test]
    fn flat_defaults() {
        let data = data_with(flat(
            Compound::new().with("layers", Tag::List(vec![layer("minecraft:stone", 3i32)])),
        ));
        let StoredGenerator::Flat(settings) = generator_of(&data) else {
            panic!("expected flat");
        };
        assert_eq!(settings.layers, [FlatLayerSpec::new("minecraft:stone", 3)]);
        assert_eq!(settings.biome, "minecraft:plains");
        assert!(!settings.features);
        assert!(!settings.lakes);
        assert_eq!(settings.structure_overrides, None);
        // `generate_structures` is absent from `data`: vanilla's default is true.
        assert!(settings.generate_structures);
    }

    #[test]
    fn flat_lenient_fields() {
        let data = data_with(flat(
            Compound::new()
                .with("layers", Tag::List(vec![layer("unknown:block", 2i8)]))
                .with("biome", 5i32)
                .with("features", 1i32)
                .with("lakes", 1.0f64)
                .with("structure_overrides", "#minecraft:villages"),
        ))
        .with("generate_structures", 0i8);
        let StoredGenerator::Flat(settings) = generator_of(&data) else {
            panic!("expected flat");
        };
        // Unknown blocks are kept for the generator to report.
        assert_eq!(settings.layers, [FlatLayerSpec::new("unknown:block", 2)]);
        assert_eq!(settings.biome, "minecraft:plains");
        assert!(settings.features);
        assert!(settings.lakes);
        assert_eq!(
            settings.structure_overrides,
            Some(vec!["#minecraft:villages".to_owned()])
        );
        assert!(!settings.generate_structures);

        let bad_overrides = data_with(flat(
            Compound::new()
                .with("layers", Tag::List(vec![]))
                .with("structure_overrides", Tag::List(vec![Tag::Int(1)])),
        ));
        let StoredGenerator::Flat(settings) = generator_of(&bad_overrides) else {
            panic!("expected flat");
        };
        assert!(settings.layers.is_empty());
        assert_eq!(settings.structure_overrides, None);
    }

    #[test]
    fn malformed_flat_settings_are_other() {
        let cases = [
            (
                "no settings",
                Compound::new().with("type", "minecraft:flat"),
            ),
            ("no layers", flat(Compound::new())),
            (
                "layer without block",
                flat(Compound::new().with(
                    "layers",
                    Tag::List(vec![Tag::Compound(Compound::new().with("height", 1i32))]),
                )),
            ),
            (
                "negative height",
                flat(
                    Compound::new()
                        .with("layers", Tag::List(vec![layer("minecraft:stone", -1i32)])),
                ),
            ),
            (
                "too tall",
                flat(Compound::new().with(
                    "layers",
                    Tag::List(vec![
                        layer("minecraft:stone", 4000i32),
                        layer("minecraft:dirt", 65i32),
                    ]),
                )),
            ),
            (
                "layer not a compound",
                flat(Compound::new().with("layers", Tag::List(vec![Tag::from("stone")]))),
            ),
        ];
        for (name, generator) in cases {
            let kind = other_kind(generator_of(&data_with(generator)));
            assert!(
                kind.starts_with("minecraft:flat (malformed: "),
                "{name}: {kind}"
            );
        }
    }

    #[test]
    fn noise_settings_by_id_or_inline() {
        let by_id = Compound::new()
            .with("type", "noise")
            .with(
                "biome_source",
                Compound::new().with("type", "minecraft:fixed"),
            )
            .with("settings", "overworld");
        assert_eq!(
            generator_of(&data_with(by_id)),
            StoredGenerator::Noise {
                settings: Some("minecraft:overworld".to_owned()),
                // Absent from `data`: vanilla's default is true.
                generate_structures: true,
            }
        );
        let inline = Compound::new()
            .with("type", "minecraft:noise")
            .with(
                "biome_source",
                Compound::new().with("type", "minecraft:fixed"),
            )
            .with("settings", Compound::new().with("sea_level", 63i32));
        assert_eq!(
            generator_of(&data_with(inline)),
            StoredGenerator::Noise {
                settings: None,
                generate_structures: true,
            }
        );
        for broken in [
            Compound::new()
                .with("type", "minecraft:noise")
                .with("settings", "minecraft:overworld"),
            Compound::new()
                .with("type", "minecraft:noise")
                .with("biome_source", Compound::new()),
            Compound::new()
                .with("type", "minecraft:noise")
                .with("biome_source", Compound::new())
                .with("settings", 3i32),
            Compound::new()
                .with("type", "minecraft:noise")
                .with("biome_source", Compound::new())
                .with("settings", "Not An Id"),
        ] {
            let kind = other_kind(generator_of(&data_with(broken)));
            assert!(kind.starts_with("minecraft:noise (malformed: "), "{kind}");
        }
    }

    #[test]
    fn other_generators() {
        let debug = Compound::new().with("type", "minecraft:debug");
        assert_eq!(
            other_kind(generator_of(&data_with(debug))),
            "minecraft:debug"
        );
        let custom = Compound::new().with("type", "terra:terra");
        assert_eq!(other_kind(generator_of(&data_with(custom))), "terra:terra");

        let no_type = Compound::new().with("settings", "x");
        assert!(other_kind(generator_of(&data_with(no_type))).contains("malformed"));
        let bad_type = Compound::new().with("type", "Bad Type");
        assert!(other_kind(generator_of(&data_with(bad_type))).contains("malformed"));

        let no_generator = Compound::new().with("seed", 1i64).with(
            "dimensions",
            Compound::new().with(OVERWORLD, Compound::new().with("type", OVERWORLD)),
        );
        assert!(other_kind(generator_of(&no_generator)).contains("malformed"));
        let not_a_compound = Compound::new()
            .with("seed", 1i64)
            .with("dimensions", Compound::new().with(OVERWORLD, 3i32));
        assert!(other_kind(generator_of(&not_a_compound)).contains("malformed"));
    }
}
