//! Context number providers (M9b design D36): the `minecraft:context_int_provider` and
//! `minecraft:context_float_provider` registries and the predicates they name.
//!
//! 26.3 moved several tables into data: compost chances (the `compostable` item component),
//! furnace fuel (`cooking_fuel`: burn time and speed multiplier) and brewing fuel
//! (`brewing_fuel`: uses and speed multiplier) name entries of these registries, which compute a
//! number from the loot context (the furnace's, composter's or brewing stand's block state and a
//! random). `cargo xtask extract-data` copies every entry from the server's data pack into
//! `data/<version>/context_providers.json`; the tables here hold each entry as minified JSON, as
//! the data pack writes it. `plank_game::providers` decodes and evaluates them.

#[rustfmt::skip]
#[path = "generated/context_providers.rs"]
mod generated;

pub use generated::{FLOAT_PROVIDERS, INT_PROVIDERS, PREDICATES};

fn find(table: &'static [(&'static str, &'static str)], id: &str) -> Option<&'static str> {
    table
        .binary_search_by(|(entry, _)| entry.cmp(&id))
        .ok()
        .map(|index| table[index].1)
}

/// The JSON of the `minecraft:context_int_provider` entry `id` (e.g. `minecraft:cooking/time_coal`).
pub fn int_provider(id: &str) -> Option<&'static str> {
    find(INT_PROVIDERS, id)
}

/// The JSON of the `minecraft:context_float_provider` entry `id`.
pub fn float_provider(id: &str) -> Option<&'static str> {
    find(FLOAT_PROVIDERS, id)
}

/// The JSON of the predicate `id` (only the predicates the providers name are kept).
pub fn predicate(id: &str) -> Option<&'static str> {
    find(PREDICATES, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted_for_lookup() {
        for table in [INT_PROVIDERS, FLOAT_PROVIDERS, PREDICATES] {
            assert!(table.windows(2).all(|w| w[0].0 < w[1].0));
            for (id, json) in table {
                assert!(id.starts_with("minecraft:"), "{id}");
                assert_eq!(find(table, id), Some(*json));
            }
        }
    }

    #[test]
    fn provider_spot_values() {
        assert_eq!(INT_PROVIDERS.len(), 26);
        assert_eq!(FLOAT_PROVIDERS.len(), 4);
        assert_eq!(int_provider("minecraft:brewing/uses_default"), Some("20"));
        assert_eq!(
            int_provider("minecraft:compostable/always_add_one"),
            Some("1")
        );
        assert_eq!(
            int_provider("minecraft:cooking/fast_burn_time_reduction_factor"),
            Some("2")
        );
        assert_eq!(
            float_provider("minecraft:brewing/speed_default"),
            Some("1.0")
        );
        assert_eq!(
            float_provider("minecraft:cooking/fast_speed_multiplier"),
            Some("2.0")
        );
        let coal = int_provider("minecraft:cooking/time_coal").unwrap();
        assert!(coal.contains(r#""type":"minecraft:div""#) && coal.contains(r#""left":1600"#));
        let low = int_provider("minecraft:compostable/low").unwrap();
        assert!(low.contains(r#""type":"minecraft:number_dispatcher""#));
        assert!(low.contains(r#""weight":30"#) && low.contains(r#""weight":70"#));
        assert!(int_provider("minecraft:cooking/time_unknown").is_none());
        assert!(float_provider("minecraft:brewing/uses_default").is_none());
    }

    #[test]
    fn only_named_predicates_are_kept() {
        assert_eq!(PREDICATES.len(), 1);
        let fast = predicate("minecraft:block/fast_cooking").unwrap();
        assert!(fast.contains(r#""type":"minecraft:match_block""#));
        assert!(fast.contains("minecraft:smoker") && fast.contains("minecraft:blast_furnace"));
        assert!(predicate("minecraft:tool/can_shear").is_none());
    }
}
