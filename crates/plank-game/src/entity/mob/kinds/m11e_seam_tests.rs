//! M11e SK-K (kinds and entity state): the seam commit's focused tests (`m11e_seam_*`).
//!
//! The slice registers the villager and the wandering trader as neutral species with their
//! data records and hook table. These tests pin the registration, the lossless codec and the
//! neutral hook outcomes; VC/WT implement the kinds and flip `has_runtime_codec` when they
//! are done, after which the neutral assertions skip them (as in M11c1/M11d).

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::MobAi;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::nbt::Decoded;
use crate::entity::players::NoPlayers;
use crate::entity::{EntityKind, EntityRef};
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use crate::village::gossip::{GossipContainer, GossipType};
use crate::village::offers::MerchantOffers;
use crate::village::trader_spawn::{
    DEFAULT_SPAWN_CHANCE, DEFAULT_SPAWN_DELAY, WanderingTraderData,
};
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

/// The E1 kinds of this slice.
const E1_TYPES: [&str; 2] = ["villager", "wandering_trader"];

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn mob_of(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.as_ref(),
        _ => panic!("not a mob"),
    }
}

/// A kind whose package has not landed: the seam's neutral assertions still own it.
fn still_neutral(species: &Species) -> bool {
    !species.has_runtime_codec()
}

/// A villager compound with every key the SK-K kind owns plus one unowned plugin key.
fn villager_nbt() -> Compound {
    let mut data = Compound::new();
    data.insert("type", Tag::String("minecraft:taiga".into()));
    data.insert("profession", Tag::String("minecraft:mason".into()));
    data.insert("level", 3);
    let mut gossip = Compound::new();
    gossip.insert("Target", Tag::IntArray(vec![1, 2, 3, 4]));
    gossip.insert("Type", Tag::String("trading".into()));
    gossip.insert("Value", 7);
    let mut recipe = Compound::new();
    recipe.insert("xp", 2);
    recipe.insert("maxUses", 12);
    let mut stack = Compound::new();
    stack.insert("id", Tag::String("minecraft:bread".into()));
    stack.insert("count", 3);
    Compound::new()
        .with(
            "Offers",
            Tag::Compound(Compound::new().with(
                "Recipes",
                Tag::List(vec![Tag::Compound(recipe)]),
            )),
        )
        .with("Inventory", Tag::List(vec![Tag::Compound(stack)]))
        .with("VillagerData", Tag::Compound(data))
        .with("VillagerDataFinalized", true)
        .with("FoodLevel", 4i8)
        .with("Gossips", Tag::List(vec![Tag::Compound(gossip)]))
        .with("Xp", 42)
        .with("LastRestock", 1234i64)
        .with("LastGossipDecay", 5678i64)
        .with("RestocksToday", 2)
        // Not owned by the kind: the base keeps it, and the opaque path keeps the whole
        // compound.
        .with("PluginCustomKey", Tag::String("kept".into()))
}

/// A wandering trader compound with every key the kind owns.
fn trader_nbt() -> Compound {
    let mut stack = Compound::new();
    stack.insert("id", Tag::String("minecraft:emerald".into()));
    stack.insert("count", 5);
    Compound::new()
        .with(
            "Offers",
            Tag::Compound(Compound::new().with("Recipes", Tag::List(Vec::new()))),
        )
        .with("Inventory", Tag::List(vec![Tag::Compound(stack)]))
        .with("DespawnDelay", 1200)
        .with("wander_target", Tag::IntArray(vec![10, 64, -5]))
        .with("PluginCustomKey", Tag::Long(9))
}

#[test]
fn m11e_seam_e1_kinds_are_registered() {
    for name in E1_TYPES {
        let species = Species::for_type(type_of(name));
        let mapped = match name {
            "villager" => matches!(species, Species::Villager(_)),
            "wandering_trader" => matches!(species, Species::WanderingTrader(_)),
            _ => false,
        };
        assert!(mapped, "{name} maps to its own species");
        assert_ne!(species, Species::Generic, "{name} has its own species");
        assert!(species.is_e1(), "{name} is an E1 species");
    }
}

#[test]
fn m11e_seam_e1_kinds_map_to_the_right_e1_kind() {
    use super::{E1, Which};
    let expected = [
        ("villager", E1::Villager),
        ("wandering_trader", E1::WanderingTrader),
    ];
    for (name, kind) in expected {
        let species = Species::for_type(type_of(name));
        assert!(Which::of(&species) == Which::E1(kind), "{name}");
        assert!(super::is_e1(&species), "{name}");
    }
}

#[test]
fn m11e_seam_e1_kinds_are_opaque() {
    for name in E1_TYPES {
        let species = Species::for_type(type_of(name));
        // A landed package (`has_runtime_codec`) takes the neutral assertions over.
        if still_neutral(&species) {
            assert!(!species.is_ageable(), "{name} is not ageable yet");
        }
        assert!(!species.is_monster(), "{name} is not a monster");
        assert!(
            super::has_species_sync_data(&species),
            "{name} has a sync route"
        );
    }
}

#[test]
fn m11e_seam_villager_codec_round_trips() {
    let mut species = Species::for_type(type_of("villager"));
    let input = villager_nbt();
    species.load(&input);
    let mut out = Compound::new();
    species.save(&mut out);
    for key in super::species_keys(&species) {
        assert_eq!(out.get(key), input.get(key), "{key}");
    }
    assert!(
        out.iter()
            .all(|(key, _)| super::species_keys(&species).contains(&key)),
        "the kind writes only its own keys: {out:?}"
    );
    // The typed view: the villager data and the containers.
    let Species::Villager(state) = &species else {
        panic!("a villager");
    };
    assert!(state.finalized);
    assert_eq!(state.xp, 42);
    assert_eq!(state.food_level, 4);
    assert_eq!(state.data.level, 3);
    assert_eq!(state.gossips.len(), 1);
    assert_eq!(state.offers.as_ref().map(MerchantOffers::len), Some(1));
    assert_eq!(state.inventory.len(), 1);
}

#[test]
fn m11e_seam_wandering_trader_codec_round_trips() {
    let mut species = Species::for_type(type_of("wandering_trader"));
    let input = trader_nbt();
    species.load(&input);
    let mut out = Compound::new();
    species.save(&mut out);
    for key in super::species_keys(&species) {
        assert_eq!(out.get(key), input.get(key), "{key}");
    }
    assert!(
        out.iter()
            .all(|(key, _)| super::species_keys(&species).contains(&key)),
        "the kind writes only its own keys: {out:?}"
    );
    let Species::WanderingTrader(state) = &species else {
        panic!("a wandering trader");
    };
    assert_eq!(state.despawn_delay, 1200);
    assert_eq!(state.wander_target, Some(BlockPos::new(10, 64, -5)));
    assert_eq!(state.inventory.len(), 1);
}

#[test]
fn m11e_seam_merchant_containers_keep_unknown_tags() {
    // The gossip container keeps every stored entry, even one the typed model cannot read.
    let mut gossip = Compound::new();
    gossip.insert("Target", Tag::String("not a uuid".into()));
    gossip.insert("Value", 3);
    let nbt = Compound::new().with("Gossips", Tag::List(vec![Tag::Compound(gossip)]));
    let mut container = GossipContainer::default();
    container.load(&nbt);
    assert_eq!(container.len(), 1);
    let mut out = Compound::new();
    container.save(&mut out);
    assert_eq!(out.get("Gossips"), nbt.get("Gossips"));

    // An absent list saves as the empty list, as the codec writes it.
    let empty = GossipContainer::default();
    let mut out = Compound::new();
    empty.save(&mut out);
    assert_eq!(out.get("Gossips"), Some(&Tag::List(Vec::new())));
    assert!(empty.is_empty());

    // The offers container keeps a malformed recipe and an unknown key inside `Offers`.
    let offers_tag = Tag::Compound(
        Compound::new()
            .with("Recipes", Tag::List(vec![Tag::Int(7)]))
            .with("UnknownOfferKey", Tag::Byte(1)),
    );
    let nbt = Compound::new().with("Offers", offers_tag.clone());
    let offers = MerchantOffers::from_nbt(&nbt).expect("the Offers key");
    assert_eq!(offers.len(), 1);
    let mut out = Compound::new();
    offers.write(&mut out);
    assert_eq!(out.get("Offers"), Some(&offers_tag));
    assert!(MerchantOffers::from_nbt(&Compound::new()).is_none());
}

#[test]
fn m11e_seam_gossip_types_are_the_source_names() {
    assert_eq!(
        GossipType::ALL.map(GossipType::name),
        [
            "major_negative",
            "minor_negative",
            "minor_positive",
            "major_positive",
            "trading"
        ]
    );
    for kind in GossipType::ALL {
        assert_eq!(GossipType::from_name(kind.name()), Some(kind));
    }
    assert_eq!(GossipType::from_name("unknown"), None);
}

#[test]
fn m11e_seam_wandering_trader_saved_data_defaults() {
    let mut data = WanderingTraderData::default();
    assert_eq!(data.spawn_delay, DEFAULT_SPAWN_DELAY);
    assert_eq!(data.spawn_chance, DEFAULT_SPAWN_CHANCE);
    let mut nbt = Compound::new();
    nbt.insert("spawn_delay", 600);
    nbt.insert("spawn_chance", 50);
    nbt.insert("unknown", Tag::Byte(2));
    data.load(&nbt);
    assert_eq!((data.spawn_delay, data.spawn_chance), (600, 50));
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("spawn_delay"), nbt.get("spawn_delay"));
    assert_eq!(out.get("spawn_chance"), nbt.get("spawn_chance"));
    assert_eq!(
        out.get("unknown"),
        nbt.get("unknown"),
        "unknown keys round-trip"
    );
}

#[test]
fn m11e_seam_villager_on_disk_stays_opaque() {
    // The wandering trader stays opaque until WT.
    let stored = trader_nbt()
        .with("id", Tag::String("minecraft:wandering_trader".into()))
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
        );
    match crate::entity::nbt::decode(&stored) {
        Decoded::Opaque(kept) => assert_eq!(kept, stored, "wandering_trader stays byte for byte"),
        Decoded::Record(_) => panic!("wandering_trader decoded into a record"),
    }
    // The villager's codec is live (VC): it decodes into a record that keeps its unknown key.
    let stored = villager_nbt()
        .with("id", Tag::String("minecraft:villager".into()))
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
        );
    match crate::entity::nbt::decode(&stored) {
        Decoded::Record(record) => {
            assert!(matches!(record.kind, EntityKind::Mob(_)));
            assert_eq!(
                record.base.unknown.get("PluginCustomKey"),
                Some(&Tag::String("kept".into())),
                "an unowned key stays with the base"
            );
        }
        Decoded::Opaque(_) => panic!("villager decodes into a record"),
    }
}

#[test]
fn m11e_seam_neutral_hooks_do_nothing() {
    for name in E1_TYPES {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, 0.5));
        let mob = mob_of(&world, id);
        if !still_neutral(&mob.species) {
            continue;
        }
        assert!(
            (super::max_head_yaw(mob) - 75.0).abs() < f32::EPSILON,
            "{name}"
        );
        assert!(!super::overrides_travel(mob), "{name}");
        assert!(!super::can_stand_on_fluid(mob, 0), "{name}");
        assert_eq!(
            super::remove_when_far_away(&mob.species, false, 0),
            None,
            "{name}"
        );
        assert_eq!(
            super::sounds(mob, type_of(name)),
            super::super::sounds::MobSoundSet::default(),
            "{name}"
        );
        let mut ai = MobAi::default();
        super::register_goals(&mob.species, &mut ai, type_of(name));
        assert!(ai.brain.is_none(), "{name} registers no brain yet");
        let mut seeded = JavaRandom::new(1234);
        let mut untouched = seeded.clone();
        super::constructor_draws(&mob.species, &mut ai, &mut seeded);
        assert_eq!(
            seeded.next_int(1000),
            untouched.next_int(1000),
            "{name} draws nothing"
        );
    }
}

#[test]
fn m11e_seam_neutral_damage_hooks() {
    for name in E1_TYPES {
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
            super::killed_entity(&mut world, id, other, &source),
            "{name}"
        );
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert_eq!(
            super::thunder_hit(&mut cx, 0),
            ThunderOutcome::Base,
            "{name}"
        );
    }
}

#[test]
fn m11e_seam_pre_codec_kinds_keep_the_generic_spawn_path() {
    for name in E1_TYPES {
        let species = Species::for_type(type_of(name));
        // A landed package has its type rule (VC; WT when it lands).
        if !still_neutral(&species) {
            continue;
        }
        assert!(super::is_pre_codec(&species), "{name}");
        assert!(
            !crate::entity::mob::placement::has_type_rule(&species),
            "{name} keeps the pre-seam chunk-generation path"
        );
    }
    // An implemented kind is unchanged.
    let cow = Species::for_type(type_of("cow"));
    assert!(!super::is_pre_codec(&cow));
    assert!(crate::entity::mob::placement::has_type_rule(&cow));
}

#[test]
fn m11e_seam_existing_species_are_untouched() {
    let zombie_villager = Species::for_type(type_of("zombie_villager"));
    assert!(matches!(zombie_villager, Species::ZombieVillager(_)));
    assert!(zombie_villager.has_runtime_codec());
    assert!(zombie_villager.is_c1());
    assert!(!zombie_villager.is_e1());
    assert!(matches!(Species::for_type(type_of("cow")), Species::Cow(_)));
    assert!(matches!(Species::for_type(type_of("pig")), Species::Pig(_)));
    // The villager family does not join the animal or monster families.
    let villager = Species::for_type(type_of("villager"));
    assert!(!villager.is_c1() && !super::is_d1(&villager));
}

#[test]
fn m11e_seam_cure_fields_round_trip() {
    use crate::entity::mob::kinds::zombie_villager::ZombieVillagerData;

    let mut nbt = Compound::new();
    nbt.insert("ConversionTime", 1200);
    nbt.insert("ConversionPlayer", Tag::IntArray(vec![1, 2, 3, 4]));
    let mut data = ZombieVillagerData::default();
    assert!(!data.converting());
    data.load(&nbt);
    assert!(data.converting());
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("ConversionTime"), nbt.get("ConversionTime"));
    assert_eq!(out.get("ConversionPlayer"), nbt.get("ConversionPlayer"));

    // A stored starter without a running conversion is dropped, as vanilla reads it.
    let mut orphan = ZombieVillagerData::default();
    orphan.load(&Compound::new().with("ConversionPlayer", Tag::IntArray(vec![1, 2, 3, 4])));
    assert!(!orphan.converting());
    assert_eq!(orphan.cure.conversion_player, None);
}

/// The hook names dispatched through `marker` (`d1!` or `e1!`) in the `kinds` module.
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
fn m11e_seam_e1_dispatches_every_d1_hook() {
    let source = include_str!("mod.rs");
    let d1 = dispatched_hooks(source, "d1!");
    let e1 = dispatched_hooks(source, "e1!");
    assert_eq!(d1, e1, "the D1 and E1 families dispatch the same hooks");
    assert!(d1.len() >= 30, "the parser found the call sites: {d1:?}");
}
