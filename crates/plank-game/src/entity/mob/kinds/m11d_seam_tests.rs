//! M11d SK-M tranche A: the seam commit's focused tests (`m11d_seam_mob`).
//!
//! Tranche A registers the horse family and the llamas as neutral species. These tests
//! pin the registration, the opaque codec and the neutral hook outcomes; the horse
//! behaviour itself is HA/LL's.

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

/// The horse family and the llamas of tranche A.
const HORSE_FAMILY: [&str; 7] = [
    "horse",
    "donkey",
    "mule",
    "skeleton_horse",
    "zombie_horse",
    "llama",
    "trader_llama",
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

#[test]
fn m11d_seam_mob_horse_family_is_registered() {
    for name in HORSE_FAMILY {
        let species = Species::for_type(type_of(name));
        let mapped = match name {
            "horse" => matches!(species, Species::Horse(_)),
            "donkey" => matches!(species, Species::Donkey(_)),
            "mule" => matches!(species, Species::Mule(_)),
            "skeleton_horse" => matches!(species, Species::SkeletonHorse(_)),
            "zombie_horse" => matches!(species, Species::ZombieHorse(_)),
            "llama" => matches!(species, Species::Llama(_)),
            "trader_llama" => matches!(species, Species::TraderLlama(_)),
            _ => false,
        };
        assert!(mapped, "{name} maps to its own species");
        assert_ne!(species, Species::Generic, "{name} has its own species");
    }
}

#[test]
fn m11d_seam_mob_horse_data_is_neutral() {
    use super::abstract_horse::{ChestData, HorseData};
    use super::donkey::DonkeyData;
    use super::llama::LlamaData;
    use super::mule::MuleData;
    use super::skeleton_horse::SkeletonHorseData;
    use super::trader_llama::TraderLlamaData;
    use super::zombie_horse::ZombieHorseData;

    let mut nbt = Compound::new();
    nbt.insert("Variant", 3);
    nbt.insert("ChestedHorse", true);
    let mut horse = HorseData::default();
    horse.load(&nbt);
    assert_eq!(horse, HorseData::default(), "no horse key is read yet");
    let mut chest = ChestData::default();
    chest.load(&nbt);
    assert_eq!(chest, ChestData::default(), "no chest key is read yet");
    let mut out = Compound::new();
    horse.save(&mut out);
    chest.save(&mut out);
    assert!(out.is_empty(), "no horse key is written yet");
    // The embedding kinds delegate to the horse and chest data.
    let mut donkey = DonkeyData::default();
    donkey.load(&nbt);
    assert_eq!(donkey, DonkeyData::default());
    let mut mule = MuleData::default();
    mule.load(&nbt);
    assert_eq!(mule, MuleData::default());
    let mut llama = LlamaData::default();
    llama.load(&nbt);
    assert_eq!(llama, LlamaData::default());
    let mut trader = TraderLlamaData::default();
    trader.load(&nbt);
    assert_eq!(trader, TraderLlamaData::default());
    let mut skeleton = SkeletonHorseData::default();
    skeleton.load(&nbt);
    assert_eq!(skeleton, SkeletonHorseData::default());
    let mut zombie = ZombieHorseData::default();
    zombie.load(&nbt);
    assert_eq!(zombie, ZombieHorseData::default());
}

#[test]
fn m11d_seam_mob_horse_family_is_opaque() {
    for name in HORSE_FAMILY {
        let species = Species::for_type(type_of(name));
        assert!(
            !species.has_runtime_codec(),
            "{name} is opaque until its package"
        );
        let mut out = Compound::new();
        species.save(&mut out);
        assert!(out.is_empty(), "{name} saves no species key yet");
        assert!(kinds::species_keys(&species).is_empty(), "{name}");
    }
}

#[test]
fn m11d_seam_mob_neutral_hooks_do_nothing() {
    for name in HORSE_FAMILY {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, 0.5));
        let mob = mob_of(&world, id);
        assert!(
            (kinds::max_head_yaw(mob) - 75.0).abs() < f32::EPSILON,
            "{name}"
        );
        assert!(!kinds::overrides_travel(mob), "{name}");
        assert!(!kinds::can_stand_on_fluid(mob, 0), "{name}");
        assert_eq!(
            kinds::remove_when_far_away(&mob.species, false),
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
    for name in HORSE_FAMILY {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, 0.5));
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
        Species::for_type(type_of("camel_husk")),
        Species::CamelHusk(_)
    ));
    assert!(matches!(
        Species::for_type(type_of("zombie_nautilus")),
        Species::ZombieNautilus(_)
    ));
}
