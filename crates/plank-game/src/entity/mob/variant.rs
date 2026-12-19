//! The variant registry reader (M11d design §3.6, SK-M): the data-driven entries of a
//! `minecraft:*_variant` registry, picked by spawn-condition priority and then by one
//! uniform draw, in vanilla's order.
//!
//! Each entry's JSON has an asset id (and for some kinds a model or sound data) plus
//! `spawn_conditions`: a list of `{condition?, priority}` selectors. [`pick`] unpacks one
//! candidate per selector, sorts by priority (highest first, registry order among equals),
//! keeps the candidates at the highest priority whose condition matches, and draws
//! `nextInt(count)` over them. The draw happens even when one candidate is left, as
//! vanilla's `Util.getRandomSafe` does in this version.
//!
//! The conditions are `minecraft:biome` (a biome name or `#tag`), `minecraft:structure`
//! (a structure name or tag) and `minecraft:moon_brightness` (a min/max range).
//!
//! The parsed registries are cached for the process: the JSON is static generated data.

use plank_data::game_data::PerVersion;
use serde_json::Value;

use crate::loot::random::RandomSource;

/// What a spawn condition reads about the spawn position.
#[derive(Debug, Clone, Copy, Default)]
pub struct VariantContext<'a> {
    /// The biome's full identifier (`minecraft:plains`).
    pub biome: &'a str,
    /// The structure at the position, when one is known.
    pub structure: Option<&'a str>,
    /// The moon brightness of the current moon phase, 0 to 1.
    pub moon_brightness: f32,
}

/// One variant: its registry name and its spawn selectors.
struct VariantEntry {
    name: &'static str,
    selectors: Vec<Selector>,
}

/// One `{condition?, priority}` selector of an entry.
struct Selector {
    priority: i32,
    condition: Option<Condition>,
}

/// A spawn condition.
enum Condition {
    /// `minecraft:biome`: biome names and/or `#tag`s.
    Biome(Vec<String>),
    /// `minecraft:structure`: structure names and/or `#tag`s.
    Structure(Vec<String>),
    /// `minecraft:moon_brightness`: an optional min/max range.
    MoonBrightness { min: Option<f64>, max: Option<f64> },
}

impl Condition {
    /// Whether the condition holds at `context`.
    fn matches(&self, context: &VariantContext<'_>) -> bool {
        match self {
            Self::Biome(entries) => {
                holder_matches("minecraft:worldgen/biome", entries, context.biome)
            }
            Self::Structure(entries) => context.structure.is_some_and(|structure| {
                holder_matches("minecraft:worldgen/structure", entries, structure)
            }),
            Self::MoonBrightness { min, max } => {
                let value = f64::from(context.moon_brightness);
                min.is_none_or(|min| value >= min) && max.is_none_or(|max| value <= max)
            }
        }
    }
}

/// Whether `candidate` is one of `entries` (names or `#tags`).
fn holder_matches(registry: &str, entries: &[String], candidate: &str) -> bool {
    let candidate_id = plank_data::registry::synced_registry(registry)
        .and_then(|registry| registry.id_of(candidate));
    entries.iter().any(|entry| match entry.strip_prefix('#') {
        Some(tag) => {
            let tag = if tag.contains(':') {
                tag.to_owned()
            } else {
                format!("minecraft:{tag}")
            };
            let (Some(tag), Some(candidate_id)) =
                (plank_data::tags::registry_tag(registry, &tag), candidate_id)
            else {
                return false;
            };
            tag.contains(candidate_id)
        }
        None => entry == candidate,
    })
}

/// A parsed variant registry.
struct VariantRegistry {
    entries: Vec<VariantEntry>,
}

/// The parsed registry `name` (`minecraft:pig_variant`), parsed at first use.
///
/// One [`PerVersion`] slot per known registry: the running version's data is parsed at first
/// use, so a reader never locks and nothing is leaked.
fn registry(name: &str) -> Option<&'static VariantRegistry> {
    static WOLF_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static WOLF_SOUND_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static PIG_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static PIG_SOUND_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static FROG_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static CAT_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static CAT_SOUND_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static COW_SOUND_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static COW_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static CHICKEN_SOUND_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static CHICKEN_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static ZOMBIE_NAUTILUS_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    static PAINTING_VARIANT: PerVersion<VariantRegistry> = PerVersion::new();
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let cell = match name {
        "minecraft:wolf_variant" => &WOLF_VARIANT,
        "minecraft:wolf_sound_variant" => &WOLF_SOUND_VARIANT,
        "minecraft:pig_variant" => &PIG_VARIANT,
        "minecraft:pig_sound_variant" => &PIG_SOUND_VARIANT,
        "minecraft:frog_variant" => &FROG_VARIANT,
        "minecraft:cat_variant" => &CAT_VARIANT,
        "minecraft:cat_sound_variant" => &CAT_SOUND_VARIANT,
        "minecraft:cow_sound_variant" => &COW_SOUND_VARIANT,
        "minecraft:cow_variant" => &COW_VARIANT,
        "minecraft:chicken_sound_variant" => &CHICKEN_SOUND_VARIANT,
        "minecraft:chicken_variant" => &CHICKEN_VARIANT,
        "minecraft:zombie_nautilus_variant" => &ZOMBIE_NAUTILUS_VARIANT,
        "minecraft:painting_variant" => &PAINTING_VARIANT,
        _ => return None,
    };
    Some(cell.get_or_init(|| {
        parse_registry(plank_data::registry::registry_data(name).unwrap_or_default())
    }))
}

/// Parses a registry's entries in registry order.
fn parse_registry(entries: &'static [(&'static str, &'static str)]) -> VariantRegistry {
    VariantRegistry {
        entries: entries
            .iter()
            .map(|(name, json)| VariantEntry {
                name,
                selectors: serde_json::from_str(json)
                    .ok()
                    .map_or_else(Vec::new, |value| parse_selectors(&value)),
            })
            .collect(),
    }
}

/// The `spawn_conditions` of one entry.
fn parse_selectors(value: &Value) -> Vec<Selector> {
    match value.get("spawn_conditions").and_then(Value::as_array) {
        Some(selectors) => selectors
            .iter()
            .filter_map(|selector| {
                Some(Selector {
                    #[allow(clippy::cast_possible_truncation, reason = "not a priority")]
                    priority: selector.get("priority")?.as_i64()? as i32,
                    condition: selector.get("condition").and_then(parse_condition),
                })
            })
            .collect(),
        None => Vec::new(),
    }
}

/// One `condition` object.
fn parse_condition(value: &Value) -> Option<Condition> {
    match value.get("type")?.as_str()? {
        "minecraft:biome" => Some(Condition::Biome(holder_set(value.get("biomes")?))),
        "minecraft:structure" => Some(Condition::Structure(holder_set(value.get("structures")?))),
        "minecraft:moon_brightness" => {
            let range = value.get("range")?;
            Some(Condition::MoonBrightness {
                min: range.get("min").and_then(Value::as_f64),
                max: range.get("max").and_then(Value::as_f64),
            })
        }
        _ => None,
    }
}

/// A holder set written as one identifier or a list of them.
fn holder_set(value: &Value) -> Vec<String> {
    match value {
        Value::String(entry) => vec![entry.clone()],
        Value::Array(entries) => entries
            .iter()
            .filter_map(|entry| entry.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// `VariantUtils.selectVariantToSpawn` for the variant registry `registry`: the entry
/// picked by spawn-condition priority and one uniform draw over the survivors, `None` when
/// the registry is unknown or no condition matches. The draw happens when at least one
/// entry survives (even a single one), and never otherwise.
pub fn pick(
    registry: &str,
    context: &VariantContext<'_>,
    random: &mut dyn RandomSource,
) -> Option<&'static str> {
    let registry = self::registry(registry)?;
    // One candidate per selector, in registry order.
    let mut unpacked: Vec<(usize, i32, &Selector)> = Vec::new();
    for (index, entry) in registry.entries.iter().enumerate() {
        for selector in &entry.selectors {
            unpacked.push((index, selector.priority, selector));
        }
    }
    // Highest priority first; the sort is stable, so equal priorities keep registry order.
    unpacked.sort_by_key(|(_, priority, _)| std::cmp::Reverse(*priority));
    let mut highest_matched = i32::MIN;
    let mut selected: Vec<&'static str> = Vec::new();
    for (index, priority, selector) in unpacked {
        if priority < highest_matched {
            continue;
        }
        let matches = selector
            .condition
            .as_ref()
            .is_none_or(|condition| condition.matches(context));
        if matches {
            highest_matched = priority;
            selected.push(registry.entries[index].name);
        }
    }
    if selected.is_empty() {
        return None;
    }
    let bound = i32::try_from(selected.len()).ok()?;
    let index = usize::try_from(random.next_int_bounded(bound)).unwrap_or(0);
    selected.get(index).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loot::random::LegacyRandom;

    fn context(biome: &str) -> VariantContext<'_> {
        VariantContext {
            biome,
            ..VariantContext::default()
        }
    }

    #[test]
    fn m11d_seam_mob_variant_picks_by_biome_condition() {
        assert_eq!(
            pick(
                "minecraft:pig_variant",
                &context("minecraft:snowy_plains"),
                &mut LegacyRandom::new(7)
            ),
            Some("minecraft:cold"),
        );
        assert_eq!(
            pick(
                "minecraft:pig_variant",
                &context("minecraft:desert"),
                &mut LegacyRandom::new(7)
            ),
            Some("minecraft:warm"),
        );
        assert_eq!(
            pick(
                "minecraft:pig_variant",
                &context("minecraft:plains"),
                &mut LegacyRandom::new(7)
            ),
            Some("minecraft:temperate"),
        );
    }

    #[test]
    fn m11d_seam_mob_variant_still_draws_for_one_survivor() {
        // Cold has priority 1 and is the only survivor, but getRandomSafe still draws
        // nextInt(1).
        let mut random = LegacyRandom::new(99);
        let mut expected = random.clone();
        expected.next_int_bounded(1);
        assert_eq!(
            pick(
                "minecraft:pig_variant",
                &context("minecraft:snowy_plains"),
                &mut random
            ),
            Some("minecraft:cold"),
        );
        assert_eq!(
            random.next_int_bounded(1000),
            expected.next_int_bounded(1000)
        );
    }

    #[test]
    fn m11d_seam_mob_variant_draws_once_over_equal_priorities() {
        // In a temperate biome with no structure and a dark moon, the cat registry has
        // ten priority-0 entries that match: one nextInt(10) picks among them.
        let mut random = LegacyRandom::new(123_456);
        let mut expected = random.clone();
        let index = expected.next_int_bounded(10);
        let picked = pick(
            "minecraft:cat_variant",
            &context("minecraft:plains"),
            &mut random,
        )
        .unwrap();
        assert!(picked.starts_with("minecraft:"));
        assert_eq!(
            random.next_int_bounded(1000),
            expected.next_int_bounded(1000)
        );
        assert!(index < 10);
    }

    #[test]
    fn m11d_seam_mob_variant_moon_condition_adds_a_candidate() {
        // With the near-full moon brightness, all_black's priority-0 selector matches too:
        // eleven survivors, one nextInt(11).
        let moon = VariantContext {
            biome: "minecraft:plains",
            structure: None,
            moon_brightness: 0.95,
        };
        let mut random = LegacyRandom::new(5);
        let mut expected = random.clone();
        expected.next_int_bounded(11);
        assert!(
            pick("minecraft:cat_variant", &moon, &mut random).is_some(),
            "a bright moon still picks a cat",
        );
        assert_eq!(
            random.next_int_bounded(1000),
            expected.next_int_bounded(1000)
        );
    }

    #[test]
    fn variant_registries_follow_both_version_data_sets() {
        use plank_data::{GameVersion, game_data};

        let names = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
            game_data::with_version(version, || {
                [
                    "minecraft:wolf_variant",
                    "minecraft:wolf_sound_variant",
                    "minecraft:pig_variant",
                    "minecraft:pig_sound_variant",
                    "minecraft:frog_variant",
                    "minecraft:cat_variant",
                    "minecraft:cat_sound_variant",
                    "minecraft:cow_sound_variant",
                    "minecraft:cow_variant",
                    "minecraft:chicken_sound_variant",
                    "minecraft:chicken_variant",
                    "minecraft:zombie_nautilus_variant",
                    "minecraft:painting_variant",
                ]
                .iter()
                .map(|name| {
                    (
                        (*name).to_owned(),
                        registry(name)
                            .unwrap()
                            .entries
                            .iter()
                            .map(|entry| entry.name)
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>()
            })
        });
        assert_eq!(names[0], names[1]);
        assert!(names[0].iter().all(|(_, entries)| !entries.is_empty()));

        // The parsed selectors are the running version's too: the same context and seed
        // pick the same entries in both releases.
        let picks = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
            game_data::with_version(version, || {
                let context = VariantContext {
                    biome: "minecraft:plains",
                    ..VariantContext::default()
                };
                names[0]
                    .iter()
                    .map(|(name, _)| {
                        pick(
                            name,
                            &context,
                            &mut crate::loot::random::LegacyRandom::new(5),
                        )
                    })
                    .collect::<Vec<_>>()
            })
        });
        assert_eq!(picks[0], picks[1]);
    }

    #[test]
    fn m11d_seam_mob_variant_unknown_registry_draws_nothing() {
        let mut random = LegacyRandom::new(3);
        let mut untouched = random.clone();
        assert_eq!(
            pick(
                "minecraft:not_a_variant_registry",
                &context("minecraft:plains"),
                &mut random
            ),
            None,
        );
        assert_eq!(
            random.next_int_bounded(1000),
            untouched.next_int_bounded(1000)
        );
    }
}
