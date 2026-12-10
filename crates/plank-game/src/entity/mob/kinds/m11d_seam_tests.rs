//! M11d SK-M tranche A: the seam commit's focused tests (`m11d_seam_mob`).
//!
//! Tranche A registers the horse family and the llamas as neutral species. These tests
//! pin the registration, the opaque codec and the neutral hook outcomes; the horse
//! behaviour itself is HA/LL's. A kind whose package has landed (`has_runtime_codec`) is
//! skipped by the neutral assertions and covered by its own package tests, as in M11c1.

use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::MobAi;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::mob::kinds;
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef};
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

/// The D1 kinds registered so far: the horse family and llamas (tranche A), the wolf, cat,
/// ocelot and camel (tranche B), the fox, rabbit, turtle, frog, tadpole and parrot
/// (tranche C), the axolotl, goat, polar bear, bee, panda, iron golem and snow golem
/// (tranche D), then the sniffer, allay, happy ghast, nautilus, dolphin, mooshroom and copper
/// golem (tranche E).
const D1_TYPES: [&str; 31] = [
    "horse",
    "donkey",
    "mule",
    "skeleton_horse",
    "zombie_horse",
    "llama",
    "trader_llama",
    "wolf",
    "cat",
    "ocelot",
    "camel",
    "fox",
    "rabbit",
    "turtle",
    "frog",
    "tadpole",
    "parrot",
    "axolotl",
    "goat",
    "polar_bear",
    "bee",
    "panda",
    "iron_golem",
    "snow_golem",
    "sniffer",
    "allay",
    "happy_ghast",
    "nautilus",
    "dolphin",
    "mooshroom",
    "copper_golem",
];

/// The same D1 registry names, kept independently of [`D1_TYPES`] so a dropped entry fails
/// even if the mapping test is edited to match.
const EXPECTED_D1: [&str; 31] = [
    "horse",
    "donkey",
    "mule",
    "skeleton_horse",
    "zombie_horse",
    "llama",
    "trader_llama",
    "wolf",
    "cat",
    "ocelot",
    "camel",
    "fox",
    "rabbit",
    "turtle",
    "frog",
    "tadpole",
    "parrot",
    "axolotl",
    "goat",
    "polar_bear",
    "bee",
    "panda",
    "iron_golem",
    "snow_golem",
    "sniffer",
    "allay",
    "happy_ghast",
    "nautilus",
    "dolphin",
    "mooshroom",
    "copper_golem",
];

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn mob_of(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

/// A kind whose package has not landed: the seam's neutral assertions still own it. The
/// package flips `has_runtime_codec` when it takes over.
fn still_neutral(species: &Species) -> bool {
    !species.has_runtime_codec()
}

#[test]
fn m11d_seam_mob_d1_kinds_are_registered() {
    for name in D1_TYPES {
        let species = Species::for_type(type_of(name));
        let mapped = match name {
            "horse" => matches!(species, Species::Horse(_)),
            "donkey" => matches!(species, Species::Donkey(_)),
            "mule" => matches!(species, Species::Mule(_)),
            "skeleton_horse" => matches!(species, Species::SkeletonHorse(_)),
            "zombie_horse" => matches!(species, Species::ZombieHorse(_)),
            "llama" => matches!(species, Species::Llama(_)),
            "trader_llama" => matches!(species, Species::TraderLlama(_)),
            "wolf" => matches!(species, Species::Wolf(_)),
            "cat" => matches!(species, Species::Cat(_)),
            "ocelot" => matches!(species, Species::Ocelot(_)),
            "camel" => matches!(species, Species::Camel(_)),
            "fox" => matches!(species, Species::Fox(_)),
            "rabbit" => matches!(species, Species::Rabbit(_)),
            "turtle" => matches!(species, Species::Turtle(_)),
            "frog" => matches!(species, Species::Frog(_)),
            "tadpole" => matches!(species, Species::Tadpole(_)),
            "parrot" => matches!(species, Species::Parrot(_)),
            "axolotl" => matches!(species, Species::Axolotl(_)),
            "goat" => matches!(species, Species::Goat(_)),
            "polar_bear" => matches!(species, Species::PolarBear(_)),
            "bee" => matches!(species, Species::Bee(_)),
            "panda" => matches!(species, Species::Panda(_)),
            "iron_golem" => matches!(species, Species::IronGolem(_)),
            "snow_golem" => matches!(species, Species::SnowGolem(_)),
            "sniffer" => matches!(species, Species::Sniffer(_)),
            "allay" => matches!(species, Species::Allay(_)),
            "happy_ghast" => matches!(species, Species::HappyGhast(_)),
            "nautilus" => matches!(species, Species::Nautilus(_)),
            "dolphin" => matches!(species, Species::Dolphin(_)),
            "mooshroom" => matches!(species, Species::Mooshroom(_)),
            "copper_golem" => matches!(species, Species::CopperGolem(_)),
            _ => false,
        };
        assert!(mapped, "{name} maps to its own species");
        assert_ne!(species, Species::Generic, "{name} has its own species");
    }
}

#[test]
fn m11d_seam_mob_d1_kinds_map_to_the_right_d1_kind() {
    use super::{D1, Which};
    let expected = [
        ("horse", D1::Horse),
        ("donkey", D1::Donkey),
        ("mule", D1::Mule),
        ("skeleton_horse", D1::SkeletonHorse),
        ("zombie_horse", D1::ZombieHorse),
        ("llama", D1::Llama),
        ("trader_llama", D1::TraderLlama),
        ("wolf", D1::Wolf),
        ("cat", D1::Cat),
        ("ocelot", D1::Ocelot),
        ("camel", D1::Camel),
        ("fox", D1::Fox),
        ("rabbit", D1::Rabbit),
        ("turtle", D1::Turtle),
        ("frog", D1::Frog),
        ("tadpole", D1::Tadpole),
        ("parrot", D1::Parrot),
        ("axolotl", D1::Axolotl),
        ("goat", D1::Goat),
        ("polar_bear", D1::PolarBear),
        ("bee", D1::Bee),
        ("panda", D1::Panda),
        ("iron_golem", D1::IronGolem),
        ("snow_golem", D1::SnowGolem),
        ("sniffer", D1::Sniffer),
        ("allay", D1::Allay),
        ("happy_ghast", D1::HappyGhast),
        ("nautilus", D1::Nautilus),
        ("dolphin", D1::Dolphin),
        ("mooshroom", D1::Mooshroom),
        ("copper_golem", D1::CopperGolem),
    ];
    for (name, kind) in expected {
        let species = Species::for_type(type_of(name));
        assert!(Which::of(&species) == Which::D1(kind), "{name}");
    }
}

#[test]
fn m11d_seam_mob_d1_family_coverage_is_complete() {
    use super::Which;
    for name in EXPECTED_D1 {
        let species = Species::for_type(type_of(name));
        assert!(matches!(Which::of(&species), Which::D1(_)), "{name}");
    }
    for name in D1_TYPES {
        assert!(EXPECTED_D1.contains(&name), "{name} is expected");
    }
    assert_eq!(D1_TYPES.len(), EXPECTED_D1.len());
}

#[test]
fn m11d_seam_mob_d1_kinds_are_opaque() {
    // HA's shared `AbstractHorse` base owns the common horse-family keys for every family
    // member, even before each member's own package; the rest stays opaque.
    const HORSE_BASE: [&str; 4] = ["EatingHaystack", "Bred", "Temper", "Tame"];
    let mut nbt = Compound::new();
    nbt.insert("Variant", 3);
    nbt.insert("ChestedHorse", true);
    for name in D1_TYPES {
        let mut species = Species::for_type(type_of(name));
        if !still_neutral(&species) {
            continue;
        }
        assert!(
            !species.has_runtime_codec(),
            "{name} is opaque until its package"
        );
        let fresh = species.clone();
        species.load(&nbt);
        // The shared base reads only its own keys (absent here); `Variant` and
        // `ChestedHorse` are not read by a kind that does not own them.
        assert_eq!(species, fresh, "{name} reads no species key yet");
        let mut out = Compound::new();
        species.save(&mut out);
        for key in HORSE_BASE {
            out.remove(key);
        }
        assert!(
            out.is_empty(),
            "{name} saves no species key of its own yet: {out:?}"
        );
        assert!(kinds::species_keys(&species).is_empty(), "{name}");
    }
}

#[test]
fn m11d_seam_mob_d1_kinds_reach_the_species_sync_data_route() {
    for name in D1_TYPES {
        let species = Species::for_type(type_of(name));
        assert!(kinds::is_d1(&species), "{name} is a D1 kind");
        assert!(
            kinds::has_species_sync_data(&species),
            "{name} reaches spawn's species sync_data"
        );
    }
    // The M11c1 family keeps its route.
    assert!(kinds::has_species_sync_data(&Species::for_type(type_of(
        "drowned"
    ))));
}

#[test]
fn m11d_seam_mob_neutral_hooks_do_nothing() {
    for name in D1_TYPES {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, 0.5));
        let mob = mob_of(&world, id);
        if !still_neutral(&mob.species) {
            continue;
        }
        assert!(
            (kinds::max_head_yaw(mob) - 75.0).abs() < f32::EPSILON,
            "{name}"
        );
        assert!(!kinds::overrides_travel(mob), "{name}");
        assert!(!kinds::can_stand_on_fluid(mob, 0), "{name}");
        assert_eq!(
            kinds::remove_when_far_away(&mob.species, false, 0),
            None,
            "{name}"
        );
        assert_eq!(
            kinds::sounds(mob, type_of(name)),
            super::super::sounds::MobSoundSet::default(),
            "{name}"
        );
        let mut ai = MobAi::default();
        kinds::register_goals(&mob.species, &mut ai, type_of(name));
        assert!(ai.brain.is_none(), "{name} registers no brain yet");
        // The constructor's species draws leave E untouched.
        let mut seeded = JavaRandom::new(1234);
        let mut untouched = seeded.clone();
        kinds::constructor_draws(&mob.species, &mut ai, &mut seeded);
        assert_eq!(
            seeded.next_int(1000),
            untouched.next_int(1000),
            "{name} draws nothing"
        );
    }
}

#[test]
fn m11d_seam_mob_neutral_damage_hooks() {
    for name in D1_TYPES {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, 0.5));
        if !still_neutral(&mob_of(&world, id).species) {
            continue;
        }
        let other = world.add_mob("minecraft:zombie", Vec3::new(3.5, 64.0, 0.5));
        let source = DamageSource {
            direct: Some(EntityRef::Stored(id)),
            causing: Some(EntityRef::Stored(id)),
            ..DamageSource::of("minecraft:mob_attack")
        };
        assert!(
            kinds::killed_entity(&mut world, id, other, &source),
            "{name}"
        );
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            kinds::thunder_hit(&mut cx, 0),
            ThunderOutcome::Base,
            "{name}"
        );
    }
}

#[test]
fn m11d_seam_mob_existing_species_are_untouched() {
    assert!(matches!(Species::for_type(type_of("cow")), Species::Cow(_)));
    assert!(Species::for_type(type_of("cow")).has_runtime_codec());
    assert!(matches!(Species::for_type(type_of("pig")), Species::Pig(_)));
    assert!(matches!(
        Species::for_type(type_of("chicken")),
        Species::Chicken(_)
    ));
    assert!(matches!(
        Species::for_type(type_of("camel_husk")),
        Species::CamelHusk(_)
    ));
    // Tranche B registers the camel species without changing the husk's.
    assert!(matches!(
        Species::for_type(type_of("camel")),
        Species::Camel(_)
    ));
    assert!(matches!(
        Species::for_type(type_of("zombie_nautilus")),
        Species::ZombieNautilus(_)
    ));
    // E2: the existing C1 zombie nautilus is a neutral stub, not an implemented nautilus.
    assert!(!Species::for_type(type_of("zombie_nautilus")).has_runtime_codec());
}

/// The hook names dispatched through `marker` (`c1!` or `d1!`) in the `kinds` module.
fn dispatched_hooks(source: &str, marker: &str) -> Vec<String> {
    let mut hooks: Vec<String> = source
        .lines()
        .filter_map(|line| {
            let at = line.find(marker)?;
            let rest = line[at + marker.len()..].strip_prefix("(kind, ")?;
            let end = rest.find('(')?;
            Some(rest[..end].to_owned())
        })
        .collect();
    hooks.sort();
    hooks.dedup();
    hooks
}

#[test]
fn m11d_seam_mob_d1_dispatches_every_c1_hook() {
    let source = include_str!("mod.rs");
    let c1 = dispatched_hooks(source, "c1!");
    let d1 = dispatched_hooks(source, "d1!");
    assert_eq!(c1, d1, "the C1 and D1 families dispatch the same hooks");
    assert!(c1.len() >= 30, "the parser found the call sites: {c1:?}");
}
