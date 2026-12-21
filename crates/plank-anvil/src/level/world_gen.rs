//! The seed and the level stem generators stored in `world_gen_settings` (R53), and the
//! settings a new world stores for each world preset (R55).
//!
//! Reading is lenient where vanilla's codecs are lenient and never refuses a start because of
//! a generator's content: anything Plank cannot build reads as [`StoredGenerator::Other`],
//! and the composition root then serves missing chunks empty instead of guessing (§5). Only a
//! missing seed or a missing overworld entry is an error, since without them the world cannot
//! be identified at all.

use plank_nbt::{Compound, Tag};
use plank_ports::{FlatLayerSpec, FlatSettings, LevelId, StoredBiomeSource, StoredGenerator};
use plank_types::Identifier;
use serde_json::Value;
use tracing::{error, warn};

/// The overworld's level stem key.
const OVERWORLD: &str = "minecraft:overworld";
/// The nether's level stem key.
const NETHER: &str = "minecraft:the_nether";
/// The end's level stem key.
const END: &str = "minecraft:the_end";

/// The tallest one superflat layer may be (`DimensionType.Y_SIZE`, the flat layer codec's
/// height range). A stack summing past it is kept as written (measured on Paper: the
/// height-sum check fails with the settings as its partial result) and generation clips
/// it to the dimension; see [`parse_flat_settings_json`].
const MAX_FLAT_HEIGHT: i64 = 4064;

/// A world preset (`minecraft:worldgen/world_preset`): the level stems a new world stores.
///
/// Every preset keeps vanilla's noise nether and end except `flat_all_dimensions`, which makes
/// all three levels superflat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldPreset {
    /// `minecraft:normal`: the noise overworld with the overworld multi-noise preset.
    Normal,
    /// `minecraft:flat`, with the superflat settings to store for the overworld
    /// (`generator-settings`, or [`FlatSettings::classic`]).
    Flat(FlatSettings),
    /// `minecraft:flat_all_dimensions`: a desert sandstone overworld, a basalt-deltas basalt
    /// nether and an end-stone end, all superflat.
    FlatAllDimensions,
    /// `minecraft:amplified`: the `minecraft:amplified` noise settings.
    Amplified,
    /// `minecraft:large_biomes`: the `minecraft:large_biomes` noise settings.
    LargeBiomes,
    /// `minecraft:single_biome_surface`: the overworld noise settings with a fixed plains
    /// biome source.
    SingleBiomeSurface,
    /// `minecraft:debug_all_block_states`: the `minecraft:debug` generator.
    Debug,
}

impl WorldPreset {
    /// The preset's identifier, e.g. `minecraft:large_biomes`.
    pub const fn id(&self) -> &'static str {
        match self {
            Self::Normal => "minecraft:normal",
            Self::Flat(_) => "minecraft:flat",
            Self::FlatAllDimensions => "minecraft:flat_all_dimensions",
            Self::Amplified => "minecraft:amplified",
            Self::LargeBiomes => "minecraft:large_biomes",
            Self::SingleBiomeSurface => "minecraft:single_biome_surface",
            Self::Debug => "minecraft:debug_all_block_states",
        }
    }

    /// The vanilla preset named `id` (the `minecraft` namespace may be omitted; ids are
    /// case-sensitive), with [`FlatSettings::classic`] for `flat`. `None` for any other
    /// text: legacy `level-type` names and the fallback for unknown values are the caller's.
    pub fn from_id(id: &str) -> Option<Self> {
        let id = normalized(id)?;
        Some(match id.as_str() {
            "minecraft:normal" => Self::Normal,
            "minecraft:flat" => Self::Flat(FlatSettings::classic()),
            "minecraft:flat_all_dimensions" => Self::FlatAllDimensions,
            "minecraft:amplified" => Self::Amplified,
            "minecraft:large_biomes" => Self::LargeBiomes,
            "minecraft:single_biome_surface" => Self::SingleBiomeSurface,
            "minecraft:debug_all_block_states" => Self::Debug,
            _ => return None,
        })
    }

    /// Whether the stored overworld is superflat (`flat` and `flat_all_dimensions`).
    pub const fn is_flat(&self) -> bool {
        matches!(self, Self::Flat(_) | Self::FlatAllDimensions)
    }
}

/// Reads the seed and the generator of every vanilla level stem from a `world_gen_settings`
/// document's `data`, in level order. `Err` only for a missing seed or overworld entry;
/// anything else Plank cannot build reads as [`StoredGenerator::Other`].
///
/// * The seed is `data.seed` (any numeric tag, like `Codec.LONG`).
/// * The stems are `dimensions."minecraft:overworld"`, `"minecraft:the_nether"` and
///   `"minecraft:the_end"` (a key spelled without the namespace counts, as vanilla's
///   identifier codec reads it). A missing nether or end stem is not listed; stems of other
///   (custom) levels are ignored. Each stem's `generator`:
///   * `minecraft:flat` reads `layers` (`{block, height}`), `biome` (default plains),
///     `features` and `lakes` (default false), `structure_overrides` (a string or a list;
///     absent or unreadable means all structure sets) and `data.generate_structures` (default
///     true);
///   * `minecraft:noise` gives `Noise{settings: Some(id)}`, or `None` when the settings are an
///     inline compound, with its biome source and `data.generate_structures` (default true);
///   * `minecraft:debug` gives `Debug`;
///   * any other type, or a generator compound that does not decode, gives `Other{kind}`.
pub fn parse_world_gen_settings(
    data: &Compound,
) -> Result<(i64, Vec<(LevelId, StoredGenerator)>), String> {
    let seed = data
        .long("seed")
        .ok_or_else(|| "world_gen_settings has no numeric seed".to_owned())?;
    let no_overworld = || format!("world_gen_settings has no {OVERWORLD} dimension");
    let dimensions = data.compound("dimensions").ok_or_else(no_overworld)?;
    let generate_structures = data.boolean("generate_structures").unwrap_or(true);
    let mut stems = Vec::with_capacity(LevelId::VANILLA.len());
    for level in LevelId::VANILLA {
        let Some(name) = level.name() else { continue };
        let Some(stem) = find_stem(dimensions, name) else {
            if level == LevelId::OVERWORLD {
                return Err(no_overworld());
            }
            continue;
        };
        let generator = match stem {
            Tag::Compound(stem) => parse_stem(name, stem, generate_structures),
            _ => malformed(name, "the dimension entry is not a compound"),
        };
        stems.push((level, generator));
    }
    Ok((seed, stems))
}

/// The `world_gen_settings` `data` of a new world created with `preset`, exactly as Paper
/// writes it (R55): the seed, `generate_structures`, `bonus_chest` off, and the overworld,
/// nether and end stems of the preset.
///
/// `generate_structures` is stored as given (`server.properties` `generate-structures`) for
/// every preset, superflat included, as vanilla does.
pub fn world_gen_settings_for_preset(
    seed: i64,
    preset: &WorldPreset,
    generate_structures: bool,
) -> Compound {
    let overworld = match preset {
        WorldPreset::Normal => noise_generator(multi_noise(OVERWORLD), OVERWORLD),
        WorldPreset::Flat(flat) => flat_generator(flat),
        WorldPreset::FlatAllDimensions => flat_generator(&all_dimensions_flat(LevelId::OVERWORLD)),
        WorldPreset::Amplified => noise_generator(multi_noise(OVERWORLD), "minecraft:amplified"),
        WorldPreset::LargeBiomes => {
            noise_generator(multi_noise(OVERWORLD), "minecraft:large_biomes")
        }
        WorldPreset::SingleBiomeSurface => noise_generator(
            Compound::new()
                .with("type", "minecraft:fixed")
                .with("biome", "minecraft:plains"),
            OVERWORLD,
        ),
        WorldPreset::Debug => Compound::new().with("type", "minecraft:debug"),
    };
    let (nether, end) = if *preset == WorldPreset::FlatAllDimensions {
        (
            flat_generator(&all_dimensions_flat(LevelId::NETHER)),
            flat_generator(&all_dimensions_flat(LevelId::END)),
        )
    } else {
        (
            noise_generator(multi_noise("minecraft:nether"), "minecraft:nether"),
            noise_generator(
                Compound::new().with("type", "minecraft:the_end"),
                "minecraft:end",
            ),
        )
    };
    let dimensions = Compound::new()
        .with(OVERWORLD, level_stem(OVERWORLD, overworld))
        .with(NETHER, level_stem(NETHER, nether))
        .with(END, level_stem(END, end));
    Compound::new()
        .with("seed", seed)
        .with("generate_structures", generate_structures)
        .with("bonus_chest", false)
        .with("dimensions", dimensions)
}

/// The `world_gen_settings` `data` of a new superflat world with `flat` for the overworld:
/// [`world_gen_settings_for_preset`] with [`WorldPreset::Flat`] and `generate_structures` off
/// (the setting of a Paper test world).
pub fn world_gen_settings_for_new_world(seed: i64, flat: &FlatSettings) -> Compound {
    world_gen_settings_for_preset(seed, &WorldPreset::Flat(flat.clone()), false)
}

/// The `world_gen_settings` `data` of a new `level-type=normal` world:
/// [`world_gen_settings_for_preset`] with [`WorldPreset::Normal`].
pub fn world_gen_settings_for_new_normal_world(seed: i64, generate_structures: bool) -> Compound {
    world_gen_settings_for_preset(seed, &WorldPreset::Normal, generate_structures)
}

/// The superflat settings `flat_all_dimensions` stores for a level: bedrock under 67
/// sandstone in a desert (overworld), 3 basalt in basalt deltas (nether), or 3 end stone in
/// the end (end); no features, lakes or structure overrides.
fn all_dimensions_flat(level: LevelId) -> FlatSettings {
    let (block, height, biome) = match level {
        LevelId::NETHER => ("minecraft:basalt", 3, "minecraft:basalt_deltas"),
        LevelId::END => ("minecraft:end_stone", 3, "minecraft:the_end"),
        _ => ("minecraft:sandstone", 67, "minecraft:desert"),
    };
    FlatSettings {
        layers: vec![
            FlatLayerSpec::new("minecraft:bedrock", 1),
            FlatLayerSpec::new(block, height),
        ],
        biome: biome.to_owned(),
        features: false,
        lakes: false,
        structure_overrides: None,
        generate_structures: false,
    }
}

/// A level stem: its dimension type and generator.
fn level_stem(dimension_type: &str, generator: Compound) -> Compound {
    Compound::new()
        .with("type", dimension_type)
        .with("generator", generator)
}

/// A `minecraft:noise` generator compound.
fn noise_generator(biome_source: Compound, settings: &str) -> Compound {
    Compound::new()
        .with("type", "minecraft:noise")
        .with("biome_source", biome_source)
        .with("settings", settings)
}

/// A `minecraft:multi_noise` biome source with a preset.
fn multi_noise(preset: &str) -> Compound {
    Compound::new()
        .with("type", "minecraft:multi_noise")
        .with("preset", preset)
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

/// The entry of `dimensions` for the stem `name`, under its full key or any key that parses
/// to it.
fn find_stem<'a>(dimensions: &'a Compound, name: &str) -> Option<&'a Tag> {
    dimensions.get(name).or_else(|| {
        dimensions
            .iter()
            .find(|(key, _)| normalized(key).as_deref() == Some(name))
            .map(|(_, value)| value)
    })
}

/// Decodes the generator of the level stem `name`.
fn parse_stem(name: &str, stem: &Compound, generate_structures: bool) -> StoredGenerator {
    let Some(generator) = stem.compound("generator") else {
        return malformed(name, "no generator compound");
    };
    let Some(kind) = generator.string("type") else {
        return malformed(name, "the generator has no type");
    };
    let Some(kind) = normalized(kind) else {
        return malformed(kind, "the generator type is not a valid identifier");
    };
    let parsed = match kind.as_str() {
        "minecraft:flat" => parse_flat(generator, generate_structures).map(StoredGenerator::Flat),
        "minecraft:noise" => parse_noise(generator, generate_structures),
        "minecraft:debug" => Ok(StoredGenerator::Debug),
        _ => return StoredGenerator::Other { kind },
    };
    parsed.unwrap_or_else(|why| malformed(&kind, &why))
}

/// Decodes `minecraft:flat` settings (vanilla `FlatLevelGeneratorSettings.CODEC`). A stack
/// summing past the dimension height reads back as written: Paper stores such a world
/// (measured), generation clips it, and this read is also Plank's own creation read-back.
fn parse_flat(generator: &Compound, generate_structures: bool) -> Result<FlatSettings, String> {
    let settings = generator
        .compound("settings")
        .ok_or("no settings compound")?;
    let layers = settings.list("layers").ok_or("no layers list")?;
    let mut specs = Vec::with_capacity(layers.len());
    for (index, layer) in layers.iter().enumerate() {
        let spec = layer
            .as_compound()
            .and_then(parse_layer)
            .ok_or_else(|| format!("layer {index} is not a valid {{block, height}} compound"))?;
        specs.push(spec);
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

/// Decodes the `generator-settings` JSON of the official server (26.3 and 26.4 read it the
/// same way, and Paper keeps the official reader): the flat settings codec over a JSON
/// object. An empty text is the empty object, as the properties reader substitutes it.
///
/// The official reader uses the codec's partial result when the codec fails with one
/// (measured on Paper 26.3 and 26.4, which store the partial settings): a `layers`
/// element that does not decode (unknown block, a height that is missing, not an integer
/// or outside `0..=4064`; a number written `2.0` counts as an integer) is dropped and the
/// remaining layers are used, heights summing past 4064 keep the settings as written
/// (logged), and a `lakes`/`features` that is not a boolean reads as false (logged).
/// Only a value with no partial settings fails the whole decode (`Err`, and the caller
/// keeps the flat preset): text that is not a JSON object, or `layers` missing or not a
/// list. Ids without a namespace mean `minecraft:`, everywhere.
///
/// The lenient fields also fall back inside the settings: a biome that is absent, not a
/// string or not a known biome reads as plains (logged, as vanilla logs it), and a
/// `structure_overrides` that is not one id or a list of known structure-set ids (a `#tag`
/// entry is kept as written) drops the whole field, which means every structure set.
///
/// `generate_structures` is false: the JSON has no such field, and the stored world's
/// top-level flag decides.
pub fn parse_flat_settings_json(text: &str) -> Result<FlatSettings, String> {
    let text = if text.is_empty() { "{}" } else { text };
    let value: Value = serde_json::from_str(text)
        .map_err(|error| format!("generator-settings is not JSON: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "generator-settings must be a JSON object".to_owned())?;
    Ok(FlatSettings {
        layers: parse_json_layers(object.get("layers"))?,
        biome: parse_json_biome(object.get("biome")),
        features: parse_json_bool(object, "features"),
        lakes: parse_json_bool(object, "lakes"),
        structure_overrides: parse_json_structure_overrides(object.get("structure_overrides")),
        generate_structures: false,
    })
}

/// The `layers` of `generator-settings` JSON, as the flat codec's partial result carries
/// them: elements that do not decode are dropped (logged), the rest are used as written,
/// a height sum past the dimension height included (logged). Only a missing or non-list
/// `layers` has no partial result.
fn parse_json_layers(value: Option<&Value>) -> Result<Vec<FlatLayerSpec>, String> {
    let Some(Value::Array(items)) = value else {
        return Err("generator-settings needs a `layers` array".to_owned());
    };
    let mut specs = Vec::with_capacity(items.len());
    let mut total = 0i64;
    for (index, layer) in items.iter().enumerate() {
        if let Some(spec) = parse_json_layer(layer) {
            total = total.saturating_add(i64::from(spec.height));
            specs.push(spec);
        } else {
            warn!("generator-settings: dropping layers[{index}], which does not decode");
        }
    }
    if total > MAX_FLAT_HEIGHT {
        error!("Sum of layer heights is > {MAX_FLAT_HEIGHT}, using the layers as written");
    }
    Ok(specs)
}

/// One `{block, height}` layer of `generator-settings` JSON: a known block at an integer
/// height in `0..=4064`.
fn parse_json_layer(layer: &Value) -> Option<FlatLayerSpec> {
    let layer = layer.as_object()?;
    let block = normalized(layer.get("block")?.as_str()?)?;
    plank_data::blocks::block(&block)?;
    let height = json_int(layer.get("height"))?;
    if !(0..=MAX_FLAT_HEIGHT).contains(&height) {
        return None;
    }
    Some(FlatLayerSpec::new(block, u32::try_from(height).ok()?))
}

/// A JSON number as an integer: plain integers, and floats with no fractional part.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the fraction check above leaves only integral floats, and the range check on them keeps the cast exact"
)]
fn json_int(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_number()?;
    number
        .as_i64()
        .or_else(|| number.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| {
            // 2^63 exactly: the smallest float past `i64::MAX`, and the negated bound is
            // `i64::MIN` itself.
            const TWO_63: f64 = 9_223_372_036_854_775_808.0;
            let float = number.as_f64()?;
            (float.fract() == 0.0 && (-TWO_63..TWO_63).contains(&float)).then_some(float as i64)
        })
}

/// The `biome` of `generator-settings` JSON: the known biome it names, else plains.
fn parse_json_biome(value: Option<&Value>) -> String {
    let known = value
        .and_then(Value::as_str)
        .and_then(normalized)
        .filter(|id| plank_data::registry::own_name_in_version("minecraft:worldgen/biome", id));
    if let Some(id) = known {
        id
    } else {
        error!("Unknown biome, defaulting to plains");
        "minecraft:plains".to_owned()
    }
}

/// A `lakes`/`features` flag of `generator-settings` JSON: absent is false, a boolean is
/// itself, and anything else reads as false (the codec's partial result, logged).
fn parse_json_bool(object: &serde_json::Map<String, Value>, key: &str) -> bool {
    match object.get(key) {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            warn!("generator-settings: `{key}` is not a boolean, using false");
            false
        }
    }
}

/// The `structure_overrides` of `generator-settings` JSON: one id or `#tag`, or a list of
/// them, kept as a list; anything unreadable drops the field (`None`, every set).
fn parse_json_structure_overrides(value: Option<&Value>) -> Option<Vec<String>> {
    let parsed = (|| {
        let entries: Vec<&str> = match value? {
            Value::String(set) => vec![set.as_str()],
            Value::Array(items) => items
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        entries
            .iter()
            .map(|entry| normalize_structure_set(entry))
            .collect::<Option<Vec<String>>>()
    })();
    if parsed.is_none() && value.is_some() {
        warn!("generator-settings: unreadable structure_overrides, using every structure set");
    }
    parsed
}

/// One structure-set entry of `generator-settings` JSON, normalized: `#tag` entries keep
/// their `#`, direct entries must name a known structure set.
fn normalize_structure_set(entry: &str) -> Option<String> {
    if let Some(tag) = entry.strip_prefix('#') {
        return normalized(tag).map(|id| format!("#{id}"));
    }
    let id = normalized(entry)?;
    plank_data::worldgen::structure_set(&id)?;
    Some(id)
}

/// Decodes `minecraft:noise` (vanilla `NoiseBasedChunkGenerator.CODEC`): a biome source and
/// settings given by id or inline.
fn parse_noise(generator: &Compound, generate_structures: bool) -> Result<StoredGenerator, String> {
    let biome_source = generator
        .compound("biome_source")
        .map(parse_biome_source)
        .ok_or("no biome_source compound")?;
    let settings = match generator.get("settings") {
        Some(Tag::String(id)) => Some(
            normalized(id)
                .ok_or_else(|| format!("the settings id '{id}' is not a valid identifier"))?,
        ),
        Some(Tag::Compound(_)) => None,
        Some(_) => return Err("the settings are neither an id nor a compound".to_owned()),
        None => return Err("no settings".to_owned()),
    };
    Ok(StoredGenerator::Noise {
        settings,
        biome_source,
        generate_structures,
    })
}

/// Decodes a biome source (vanilla `BiomeSource.CODEC`); one that does not decode reads as
/// [`StoredBiomeSource::Other`] naming what was wrong.
fn parse_biome_source(source: &Compound) -> StoredBiomeSource {
    let other = |kind: &str, why: &str| StoredBiomeSource::Other {
        kind: format!("{kind} (malformed: {why})"),
    };
    let Some(kind) = source.string("type") else {
        return other("biome source", "no type");
    };
    let Some(kind) = normalized(kind) else {
        return other(kind, "the type is not a valid identifier");
    };
    match kind.as_str() {
        "minecraft:multi_noise" => match (source.get("preset"), source.get("biomes")) {
            (Some(Tag::String(preset)), _) => normalized(preset).map_or_else(
                || other(&kind, "the preset is not a valid identifier"),
                |preset| StoredBiomeSource::MultiNoise {
                    preset: Some(preset),
                },
            ),
            (None, Some(Tag::List(_))) => StoredBiomeSource::MultiNoise { preset: None },
            _ => other(&kind, "neither a preset id nor a biomes list"),
        },
        "minecraft:fixed" => match source.string("biome").map(normalized) {
            Some(Some(biome)) => StoredBiomeSource::Fixed { biome },
            _ => other(&kind, "no biome id"),
        },
        "minecraft:the_end" => StoredBiomeSource::TheEnd,
        _ => StoredBiomeSource::Other { kind },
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

    fn noise(
        settings: &str,
        biome_source: StoredBiomeSource,
        generate_structures: bool,
    ) -> StoredGenerator {
        StoredGenerator::Noise {
            settings: Some(settings.to_owned()),
            biome_source,
            generate_structures,
        }
    }

    fn overworld_source() -> StoredBiomeSource {
        StoredBiomeSource::MultiNoise {
            preset: Some("minecraft:overworld".to_owned()),
        }
    }

    fn nether_source() -> StoredBiomeSource {
        StoredBiomeSource::MultiNoise {
            preset: Some("minecraft:nether".to_owned()),
        }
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
        overworld(parse_world_gen_settings(data).unwrap().1)
    }

    fn overworld(stems: Vec<(LevelId, StoredGenerator)>) -> StoredGenerator {
        assert_eq!(stems[0].0, LevelId::OVERWORLD);
        stems.into_iter().next().unwrap().1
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
            Ok((
                7,
                vec![
                    (LevelId::OVERWORLD, StoredGenerator::Flat(classic)),
                    (
                        LevelId::NETHER,
                        noise("minecraft:nether", nether_source(), false)
                    ),
                    (
                        LevelId::END,
                        noise("minecraft:end", StoredBiomeSource::TheEnd, false)
                    ),
                ]
            ))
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
            let (seed, stems) = parse_world_gen_settings(&data).unwrap();
            assert_eq!(seed, -5);
            assert_eq!(
                overworld(stems),
                noise(
                    "minecraft:overworld",
                    overworld_source(),
                    generate_structures
                )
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
        let StoredGenerator::Flat(read) = generator_of(&data) else {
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
        let stem = dimensions.remove(OVERWORLD).unwrap();
        dimensions.insert("overworld", stem);
        let (seed, stems) = parse_world_gen_settings(&data).unwrap();
        assert_eq!(seed, 9);
        assert!(matches!(overworld(stems), StoredGenerator::Flat(_)));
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
    fn stored_layers_past_the_dimension_height_read_back_as_written() {
        // A world created with a height sum past 4064 stores the layers as written
        // (measured on Paper); generation clips them to the dimension.
        let data = data_with(flat(Compound::new().with(
            "layers",
            Tag::List(vec![
                layer("minecraft:stone", 4000i32),
                layer("minecraft:dirt", 65i32),
            ]),
        )));
        let StoredGenerator::Flat(settings) = generator_of(&data) else {
            panic!("expected flat");
        };
        assert_eq!(
            settings.layers,
            [
                FlatLayerSpec::new("minecraft:stone", 4000),
                FlatLayerSpec::new("minecraft:dirt", 65),
            ]
        );
    }

    #[test]
    fn noise_settings_by_id_or_inline() {
        let by_id = Compound::new()
            .with("type", "noise")
            .with(
                "biome_source",
                Compound::new()
                    .with("type", "minecraft:fixed")
                    .with("biome", "plains"),
            )
            .with("settings", "overworld");
        assert_eq!(
            generator_of(&data_with(by_id)),
            StoredGenerator::Noise {
                settings: Some("minecraft:overworld".to_owned()),
                biome_source: StoredBiomeSource::Fixed {
                    biome: "minecraft:plains".to_owned()
                },
                // Absent from `data`: vanilla's default is true.
                generate_structures: true,
            }
        );
        let inline = Compound::new()
            .with("type", "minecraft:noise")
            .with(
                "biome_source",
                Compound::new().with("type", "minecraft:the_end"),
            )
            .with("settings", Compound::new().with("sea_level", 63i32));
        assert_eq!(
            generator_of(&data_with(inline)),
            StoredGenerator::Noise {
                settings: None,
                biome_source: StoredBiomeSource::TheEnd,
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
    fn biome_sources() {
        let source_of = |source: Compound| {
            let generator = Compound::new()
                .with("type", "minecraft:noise")
                .with("biome_source", source)
                .with("settings", "minecraft:overworld");
            match generator_of(&data_with(generator)) {
                StoredGenerator::Noise { biome_source, .. } => biome_source,
                other => panic!("expected noise, got {other:?}"),
            }
        };
        assert_eq!(
            source_of(
                Compound::new()
                    .with("type", "multi_noise")
                    .with("preset", "nether")
            ),
            nether_source()
        );
        assert_eq!(
            source_of(
                Compound::new()
                    .with("type", "minecraft:multi_noise")
                    .with("biomes", Tag::List(vec![]))
            ),
            StoredBiomeSource::MultiNoise { preset: None }
        );
        assert_eq!(
            source_of(Compound::new().with("type", "minecraft:checkerboard")),
            StoredBiomeSource::Other {
                kind: "minecraft:checkerboard".to_owned()
            }
        );
        for broken in [
            Compound::new(),
            Compound::new().with("type", "Bad Type"),
            Compound::new().with("type", "minecraft:multi_noise"),
            Compound::new()
                .with("type", "minecraft:multi_noise")
                .with("preset", "Not An Id"),
            Compound::new().with("type", "minecraft:fixed"),
            Compound::new()
                .with("type", "minecraft:fixed")
                .with("biome", 3i32),
        ] {
            let StoredBiomeSource::Other { kind } = source_of(broken.clone()) else {
                panic!("{broken:?} decoded");
            };
            assert!(kind.contains("(malformed: "), "{kind}");
        }
    }

    #[test]
    fn every_vanilla_stem_is_read_in_level_order() {
        let stem = |generator: Compound| Compound::new().with("generator", generator);
        let data = Compound::new().with("seed", 1i64).with(
            "dimensions",
            Compound::new()
                .with(
                    "the_end",
                    stem(Compound::new().with("type", "minecraft:debug")),
                )
                .with(
                    "custom:moon",
                    stem(Compound::new().with("type", "minecraft:debug")),
                )
                .with(OVERWORLD, stem(Compound::new().with("type", "x:y"))),
        );
        let (_, stems) = parse_world_gen_settings(&data).unwrap();
        assert_eq!(
            stems,
            [
                (
                    LevelId::OVERWORLD,
                    StoredGenerator::Other {
                        kind: "x:y".to_owned()
                    }
                ),
                (LevelId::END, StoredGenerator::Debug),
            ]
        );
        let broken_nether = Compound::new().with("seed", 1i64).with(
            "dimensions",
            Compound::new()
                .with(
                    OVERWORLD,
                    stem(Compound::new().with("type", "minecraft:debug")),
                )
                .with(NETHER, 5i32),
        );
        let (_, stems) = parse_world_gen_settings(&broken_nether).unwrap();
        assert_eq!(stems[1].0, LevelId::NETHER);
        assert!(other_kind(stems[1].1.clone()).starts_with("minecraft:the_nether (malformed"));
    }

    #[test]
    fn every_preset_writes_vanillas_stems_and_reads_back() {
        let presets = [
            WorldPreset::Normal,
            WorldPreset::Flat(FlatSettings::classic()),
            WorldPreset::FlatAllDimensions,
            WorldPreset::Amplified,
            WorldPreset::LargeBiomes,
            WorldPreset::SingleBiomeSurface,
            WorldPreset::Debug,
        ];
        for preset in &presets {
            assert_eq!(WorldPreset::from_id(preset.id()).as_ref(), Some(preset));
            let data = world_gen_settings_for_preset(3, preset, true);
            assert_eq!(
                data.get("generate_structures"),
                Some(&Tag::Byte(1)),
                "{preset:?}"
            );
            assert_eq!(data.get("bonus_chest"), Some(&Tag::Byte(0)));
            let dimensions = data.compound("dimensions").unwrap();
            let keys: Vec<&str> = dimensions.iter().map(|(k, _)| k).collect();
            assert_eq!(keys, [OVERWORLD, NETHER, END]);
            for (key, stem) in dimensions.iter() {
                assert_eq!(stem.as_compound().unwrap().string("type"), Some(key));
            }
            let (seed, stems) = parse_world_gen_settings(&data).unwrap();
            assert_eq!(seed, 3);
            let levels: Vec<LevelId> = stems.iter().map(|(level, _)| *level).collect();
            assert_eq!(levels, LevelId::VANILLA);
            let structures = true;
            let expected_overworld = match preset {
                WorldPreset::Normal => noise("minecraft:overworld", overworld_source(), true),
                WorldPreset::Flat(flat) => StoredGenerator::Flat(FlatSettings {
                    generate_structures: true,
                    ..flat.clone()
                }),
                WorldPreset::FlatAllDimensions => StoredGenerator::Flat(FlatSettings {
                    generate_structures: true,
                    ..all_dimensions_flat(LevelId::OVERWORLD)
                }),
                WorldPreset::Amplified => noise("minecraft:amplified", overworld_source(), true),
                WorldPreset::LargeBiomes => {
                    noise("minecraft:large_biomes", overworld_source(), true)
                }
                WorldPreset::SingleBiomeSurface => noise(
                    "minecraft:overworld",
                    StoredBiomeSource::Fixed {
                        biome: "minecraft:plains".to_owned(),
                    },
                    true,
                ),
                WorldPreset::Debug => StoredGenerator::Debug,
            };
            assert_eq!(stems[0].1, expected_overworld, "{preset:?}");
            if *preset == WorldPreset::FlatAllDimensions {
                assert_eq!(
                    stems[1].1,
                    StoredGenerator::Flat(FlatSettings {
                        generate_structures: true,
                        ..all_dimensions_flat(LevelId::NETHER)
                    })
                );
                assert_eq!(
                    stems[2].1,
                    StoredGenerator::Flat(FlatSettings {
                        generate_structures: true,
                        ..all_dimensions_flat(LevelId::END)
                    })
                );
            } else {
                assert_eq!(
                    stems[1].1,
                    noise("minecraft:nether", nether_source(), structures)
                );
                assert_eq!(
                    stems[2].1,
                    noise("minecraft:end", StoredBiomeSource::TheEnd, structures)
                );
            }
        }
    }

    #[test]
    fn flat_all_dimensions_matches_vanillas_preset() {
        let data = world_gen_settings_for_preset(0, &WorldPreset::FlatAllDimensions, false);
        let settings = |key: &str| {
            data.compound("dimensions")
                .and_then(|d| d.compound(key))
                .and_then(|s| s.compound("generator"))
                .and_then(|g| g.compound("settings"))
                .cloned()
                .unwrap()
        };
        let layer = |block: &str, height: i32| {
            Tag::Compound(Compound::new().with("block", block).with("height", height))
        };
        assert_eq!(
            settings(NETHER),
            Compound::new()
                .with(
                    "layers",
                    Tag::List(vec![
                        layer("minecraft:bedrock", 1),
                        layer("minecraft:basalt", 3)
                    ])
                )
                .with("biome", "minecraft:basalt_deltas")
                .with("features", false)
                .with("lakes", false)
        );
        assert_eq!(
            settings(OVERWORLD).string("biome"),
            Some("minecraft:desert")
        );
        assert_eq!(settings(END).string("biome"), Some("minecraft:the_end"));
    }

    #[test]
    fn preset_ids() {
        assert_eq!(
            WorldPreset::from_id("large_biomes"),
            Some(WorldPreset::LargeBiomes)
        );
        assert_eq!(
            WorldPreset::from_id("minecraft:flat"),
            Some(WorldPreset::Flat(FlatSettings::classic()))
        );
        for unknown in [
            "default",
            "largebiomes",
            "LARGE_BIOMES",
            "custom:normal",
            "",
        ] {
            assert_eq!(WorldPreset::from_id(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn generator_settings_json_gives_the_custom_flat_settings() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let parsed = parse_flat_settings_json(
            r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":3},{"block":"grass_block","height":1}],"biome":"desert","lakes":true,"features":true,"structure_overrides":["minecraft:strongholds","villages"]}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.layers,
            [
                FlatLayerSpec::new("minecraft:bedrock", 1),
                FlatLayerSpec::new("minecraft:stone", 3),
                FlatLayerSpec::new("minecraft:grass_block", 1),
            ]
        );
        assert_eq!(parsed.biome, "minecraft:desert");
        assert!(parsed.lakes);
        assert!(parsed.features);
        assert_eq!(
            parsed.structure_overrides,
            Some(vec![
                "minecraft:strongholds".to_owned(),
                "minecraft:villages".to_owned()
            ])
        );
        // The JSON codec has no `generate_structures` field: the stored world's top-level
        // flag decides, as for the presets.
        assert!(!parsed.generate_structures);
    }

    #[test]
    fn generator_settings_json_defaults_and_a_single_override() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let parsed = parse_flat_settings_json(
            r#"{"layers":[{"block":"stone","height":2}],"structure_overrides":"minecraft:villages"}"#,
        )
        .unwrap();
        assert_eq!(parsed.layers, [FlatLayerSpec::new("minecraft:stone", 2)]);
        assert_eq!(parsed.biome, "minecraft:plains");
        assert!(!parsed.lakes);
        assert!(!parsed.features);
        assert_eq!(
            parsed.structure_overrides,
            Some(vec!["minecraft:villages".to_owned()])
        );
        // An integral JSON number written with a fraction is still a height.
        let parsed =
            parse_flat_settings_json(r#"{"layers":[{"block":"stone","height":2.0}]}"#).unwrap();
        assert_eq!(parsed.layers, [FlatLayerSpec::new("minecraft:stone", 2)]);
        assert_eq!(parsed.structure_overrides, None);
    }

    #[test]
    fn generator_settings_json_lenient_fields_fall_back_inside_the_settings() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let layer = r#"{"block":"minecraft:stone","height":1}"#;
        // An unknown biome, a missing biome and a non-string biome all read as plains
        // (vanilla's lenient biome field), and the layers still apply.
        for text in [
            format!(r#"{{"biome":"minecraft:no_such_biome","layers":[{layer}]}}"#),
            format!(r#"{{"biome":5,"layers":[{layer}]}}"#),
            format!(r#"{{"layers":[{layer}]}}"#),
        ] {
            let parsed = parse_flat_settings_json(&text).unwrap();
            assert_eq!(parsed.biome, "minecraft:plains", "{text}");
            assert_eq!(
                parsed.layers,
                [FlatLayerSpec::new("minecraft:stone", 1)],
                "{text}"
            );
        }
        // An unreadable `structure_overrides` drops the whole field (every structure set),
        // as vanilla's lenient holder-set field does.
        for overrides in [
            r#""minecraft:no_such_set""#,
            r#""Bad Set""#,
            r#"["minecraft:villages",3]"#,
            r#"["minecraft:villages","minecraft:no_such_set"]"#,
        ] {
            let text = format!(
                r#"{{"layers":[{{"block":"minecraft:stone","height":1}}],"structure_overrides":{overrides}}}"#
            );
            let parsed = parse_flat_settings_json(&text).unwrap();
            assert_eq!(parsed.structure_overrides, None, "{text}");
        }
        let text =
            r#"{"layers":[{"block":"minecraft:stone","height":1}],"structure_overrides":[]}"#;
        let parsed = parse_flat_settings_json(text).unwrap();
        assert_eq!(parsed.structure_overrides, Some(Vec::new()));
    }

    #[test]
    fn generator_settings_json_without_a_layers_list_is_an_error() {
        // Only a value with no partial settings at all fails the whole decode (and keeps
        // the preset): the layers field itself must be a list.
        for text in [
            "",
            "not json",
            "[]",
            "{}",
            r#"{"biome":"minecraft:desert"}"#,
            r#"{"layers":{}}"#,
            r#"{"layers":"stone"}"#,
            r#"{"layers":5,"lakes":"true"}"#,
        ] {
            assert!(parse_flat_settings_json(text).is_err(), "accepted: {text}");
        }
    }

    #[test]
    fn generator_settings_json_partial_results_are_used() {
        // Measured on Paper 26.3 and 26.4: the codec's partial settings are used when a
        // layer element fails (the layer is dropped), when the heights sum past the
        // dimension height (the settings are used as written), and when `lakes` or
        // `features` is not a boolean (the flag reads false).
        let good = r#"{"block":"minecraft:stone","height":3}"#;
        let bedrock = r#"{"block":"minecraft:bedrock","height":1}"#;
        for bad in [
            r#"{"block":"minecraft:no_such_block","height":5}"#,
            r#"{"block":"minecraft:stone","height":5000}"#,
            r#"{"block":"minecraft:stone","height":-1}"#,
            r#"{"block":"minecraft:stone","height":1.5}"#,
            r#"{"block":"minecraft:stone"}"#,
            r#"{"height":1}"#,
            r#"{"block":"BAD BLOCK","height":1}"#,
            r#""stone""#,
        ] {
            let text = format!(r#"{{"layers":[{bedrock},{bad},{good}]}}"#);
            let parsed = parse_flat_settings_json(&text).unwrap();
            assert_eq!(
                parsed.layers,
                [
                    FlatLayerSpec::new("minecraft:bedrock", 1),
                    FlatLayerSpec::new("minecraft:stone", 3),
                ],
                "{text}"
            );
        }
        // Every layer bad: the partial settings are a list with no layers.
        let parsed = parse_flat_settings_json(
            r#"{"layers":[{"block":"minecraft:no_such_block","height":1}]}"#,
        )
        .unwrap();
        assert!(parsed.layers.is_empty());
        // Heights summing past 4064: used as written (and stored as written).
        let parsed = parse_flat_settings_json(
            r#"{"layers":[{"block":"minecraft:stone","height":4000},{"block":"minecraft:dirt","height":65}]}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.layers,
            [
                FlatLayerSpec::new("minecraft:stone", 4000),
                FlatLayerSpec::new("minecraft:dirt", 65),
            ]
        );
        let data = world_gen_settings_for_preset(3, &WorldPreset::Flat(parsed.clone()), true);
        let StoredGenerator::Flat(read) = generator_of(&data) else {
            panic!("expected flat");
        };
        assert_eq!(
            read,
            FlatSettings {
                generate_structures: true,
                ..parsed
            }
        );
        // Non-boolean flags read as false; the layers still apply.
        let parsed = parse_flat_settings_json(
            r#"{"layers":[{"block":"minecraft:stone","height":1}],"lakes":"true"}"#,
        )
        .unwrap();
        assert!(!parsed.lakes);
        assert_eq!(parsed.layers, [FlatLayerSpec::new("minecraft:stone", 1)]);
        let parsed = parse_flat_settings_json(
            r#"{"layers":[{"block":"minecraft:stone","height":1}],"features":1}"#,
        )
        .unwrap();
        assert!(!parsed.features);
        assert_eq!(parsed.layers, [FlatLayerSpec::new("minecraft:stone", 1)]);
    }

    #[test]
    fn generator_settings_json_round_trips_through_the_stored_settings() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let parsed = parse_flat_settings_json(
            r#"{"layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:sand","height":4}],"biome":"minecraft:desert","features":true,"structure_overrides":["minecraft:villages"]}"#,
        )
        .unwrap();
        let data = world_gen_settings_for_preset(7, &WorldPreset::Flat(parsed.clone()), true);
        let StoredGenerator::Flat(read) = generator_of(&data) else {
            panic!("expected flat");
        };
        assert_eq!(
            read,
            FlatSettings {
                generate_structures: true,
                ..parsed
            }
        );
    }

    #[test]
    fn other_generators() {
        let debug = Compound::new().with("type", "minecraft:debug");
        assert_eq!(generator_of(&data_with(debug)), StoredGenerator::Debug);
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
