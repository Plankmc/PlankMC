//! Every living type of the registry has its air rule named here, so a new type cannot
//! slip through unnoticed.

use std::collections::BTreeSet;

use plank_data::entities::{ENTITY_TYPES, entity_type};

use super::*;

/// The types with `LivingEntity`'s own rule.
const USUAL_TYPES: &[&str] = &[
    "allay",
    "armadillo",
    "armor_stand",
    "bat",
    "bee",
    "blaze",
    "bogged",
    "breeze",
    "camel",
    "camel_husk",
    "cat",
    "cave_spider",
    "chicken",
    "copper_golem",
    "cow",
    "creaking",
    "creeper",
    "donkey",
    "drowned",
    "elder_guardian",
    "ender_dragon",
    "enderman",
    "endermite",
    "evoker",
    "fox",
    "frog",
    "frostbite",
    "ghast",
    "giant",
    "goat",
    "guardian",
    "hoglin",
    "horse",
    "husk",
    "illusioner",
    "llama",
    "magma_cube",
    "mannequin",
    "mooshroom",
    "mule",
    "ocelot",
    "panda",
    "parched",
    "parrot",
    "phantom",
    "pig",
    "piglin",
    "piglin_brute",
    "pillager",
    "player",
    "polar_bear",
    "rabbit",
    "ravager",
    "sheep",
    "shulker",
    "silverfish",
    "skeleton",
    "skeleton_horse",
    "slime",
    "sniffer",
    "snow_golem",
    "spider",
    "stray",
    "strider",
    "trader_llama",
    "turtle",
    "vex",
    "villager",
    "vindicator",
    "wandering_trader",
    "warden",
    "witch",
    "wither",
    "wither_skeleton",
    "wolf",
    "zoglin",
    "zombie",
    "zombie_horse",
    "zombie_nautilus",
    "zombie_villager",
    "zombified_piglin",
];

/// The water animals that suffocate on land.
const SUFFOCATING: &[&str] = &[
    "cod",
    "salmon",
    "pufferfish",
    "tropical_fish",
    "tadpole",
    "squid",
    "glow_squid",
];

fn living_types() -> BTreeSet<String> {
    (0..ENTITY_TYPES.len())
        .filter(|&id| {
            u16::try_from(id)
                .ok()
                .and_then(entity_type)
                .is_some_and(plank_data::entities::EntityType::is_living)
        })
        .filter_map(|id| crate::entity::types::type_name(i32::try_from(id).ok()?))
        .map(|name| name.trim_start_matches("minecraft:").to_owned())
        .collect()
}

fn rule_of(name: &str) -> Rule {
    rule(crate::entity::types::type_id(&format!("minecraft:{name}")).expect("a type"))
}

#[test]
fn every_living_type_has_a_named_air_rule() {
    let special = [
        (
            "happy_ghast",
            Rule {
                breath: Breath::Baby,
                ..USUAL
            },
        ),
        (
            "sulfur_cube",
            Rule {
                breath: Breath::BodyItem,
                ..USUAL
            },
        ),
        (
            "iron_golem",
            Rule {
                loss: Loss::Never,
                ..USUAL
            },
        ),
        (
            "dolphin",
            Rule {
                max: 4800,
                refill: Refill::Full,
                ..USUAL
            },
        ),
        (
            "axolotl",
            Rule {
                max: 6000,
                land: Land::DriesOutUnlessRain,
                ..USUAL
            },
        ),
        (
            "nautilus",
            Rule {
                land: Land::DriesOut,
                ..USUAL
            },
        ),
    ];
    let suffocating = Rule {
        land: Land::Suffocates,
        ..USUAL
    };
    let mut named = BTreeSet::new();
    let listed = USUAL_TYPES
        .iter()
        .map(|&name| (name, USUAL))
        .chain(SUFFOCATING.iter().map(|&name| (name, suffocating)))
        .chain(special);
    for (name, expected) in listed {
        assert_eq!(rule_of(name), expected, "{name}");
        assert!(named.insert(name.to_owned()), "{name} is named twice");
    }
    assert_eq!(named, living_types());
}
