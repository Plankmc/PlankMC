//! FR's focused tadpole tests (`m11d_fr`): the bucket codec and synched flag, the baby age
//! at spawn, the growth into a biome frog, the slime ball feeding, the spawn rule and the
//! sounds.

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::*;
use crate::entity::EntityKind;
use crate::entity::data::index;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 5;

fn tadpole_type() -> i32 {
    crate::entity::types::type_id("minecraft:tadpole").unwrap()
}

fn frog_type() -> i32 {
    crate::entity::types::type_id("minecraft:frog").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

fn age(world: &MemoryWorld, id: i32) -> i32 {
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    let crate::entity::mob::species::Species::Tadpole(data) = &mob.species else {
        panic!("not a tadpole")
    };
    data.age
}

fn set_age(world: &mut MemoryWorld, id: i32, value: i32) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob")
    };
    let crate::entity::mob::species::Species::Tadpole(data) = &mut mob.species else {
        panic!("not a tadpole")
    };
    data.age = value;
}

fn interact(world: &mut MemoryWorld, id: i32, hand: Hand) -> InteractionResult {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    super::interact(&mut cx, PLAYER, hand)
}

fn world_with(hand: ItemId) -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let mut facts = PlayerFacts::standing(PLAYER, AT);
    facts.hands[0] = hand;
    world.add_player(facts);
    let id = world.add_mob("minecraft:tadpole", AT);
    (world, id)
}

#[test]
fn m11d_fr_tadpole_codec_round_trips_its_own_age() {
    let data = TadpoleData::default();
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("Age"), Some(&Tag::Int(0)));
    assert_eq!(out.get("FromBucket"), Some(&Tag::Byte(1)));
    let mut back = TadpoleData::default();
    back.load(&out);
    assert_eq!(back, data);

    let data = TadpoleData { age: 12_345 };
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("Age"), Some(&Tag::Int(12_345)));
    let mut back = TadpoleData::default();
    back.load(&out);
    assert_eq!(back, data);
}

#[test]
fn m11d_fr_tadpole_sync_leaves_from_bucket_at_its_default() {
    let type_id = tadpole_type();
    let slot = index(type_id, "FROM_BUCKET").unwrap();
    let mut data = SynchedData::default();
    sync_data(type_id, &TadpoleData { age: 100 }, &mut data);
    assert_eq!(
        data.get(slot),
        None,
        "setFromBucket is a no-op for a tadpole"
    );
}

#[test]
fn m11d_fr_tadpole_finalize_keeps_age_zero_then_mob_part() {
    let mut world = MemoryWorld::new();
    world.fill_biome(crate::environment::climate::biome_id("minecraft:plains").unwrap());
    world.seed_randoms(7, 1234, 9);
    let mut tadpole = spawn::create(&mut world, tadpole_type(), AT);
    let mut group = SpawnGroupData::default();
    let mut expected = world.context_ref().random.clone();
    // The ageable part draws no baby roll for the group's first member, then Mob's part.
    expected.triangle(0.0, 0.114_850_000_000_000_01);
    expected.next_float();
    spawn::finalize_spawn(&mut world, &mut tadpole, SpawnReason::Natural, &mut group);
    let EntityKind::Mob(mob) = &tadpole.kind else {
        panic!("not a mob")
    };
    let crate::entity::mob::species::Species::Tadpole(data) = &mob.species else {
        panic!("not a tadpole")
    };
    assert_eq!(data.age, 0, "a fresh tadpole");
    assert_eq!(mob.mob.ageable.unwrap().age, 0, "the shared age stays 0");
    assert_eq!(
        world.context().random.next_int_bounded(1000),
        expected.next_int_bounded(1000),
        "the level random is exactly where the draws leave it"
    );
}

#[test]
#[allow(clippy::float_cmp, reason = "exact constants compared in tests")]
fn m11d_fr_tadpole_grows_into_a_biome_frog() {
    let mut world = MemoryWorld::new();
    world.fill_biome(crate::environment::climate::biome_id("minecraft:desert").unwrap());
    world.seed_randoms(7, 1234, 9);
    let id = world.add_mob("minecraft:tadpole", AT);
    // A young tadpole only gets one tick older.
    set_age(&mut world, id, 100);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(!grow(&mut cx));
    }
    assert_eq!(age(&world, id), 101);
    assert!(world.context_ref().entities.get(id).is_some());

    // The last tick converts it to a frog, which takes the biome's variant (warm in a
    // desert).
    set_age(&mut world, id, TICKS_TO_BE_FROG - 1);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(grow(&mut cx));
    }
    assert!(world.context_ref().entities.get(id).is_none());
    let frog = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.type_id == frog_type())
        .expect("a frog");
    let EntityKind::Mob(mob) = &frog.kind else {
        panic!("not a mob")
    };
    let crate::entity::mob::species::Species::Frog(data) = &mob.species else {
        panic!("not a frog")
    };
    assert_eq!(data.variant, "minecraft:warm");
    // `frog.setPersistenceRequired()` and `playSound(TADPOLE_GROW_UP, 0.15, 1.0)`.
    assert!(mob.mob.persistence_required);
    let grow_up = crate::blocks::sign::sound_id("minecraft:entity.tadpole.grow_up").unwrap();
    assert!(
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(
                event,
                crate::entity::events::EntityEvent::Sound { sound, volume, pitch, .. }
                    if *sound == grow_up && *volume == 0.15 && *pitch == 1.0
            )),
        "the grow-up sound plays"
    );

    // An age-locked tadpole never grows.
    let id = world.add_mob("minecraft:tadpole", AT);
    set_age(&mut world, id, 100);
    let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind else {
        panic!("not a mob")
    };
    mob.mob.ageable.as_mut().unwrap().age_locked = true;
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(!grow(&mut cx));
    }
    assert_eq!(age(&world, id), 100);
}

/// `Tadpole.ageUp`: the frog is fudged clear of the wall the tadpole grew beside
/// (`fudgePositionAfterSizeChange` with the tadpole's dimensions).
#[test]
fn m11d_fr_a_tadpole_growing_beside_a_wall_fudges_clear_of_it() {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    world.put(plank_types::BlockPos::new(1, 64, 0), stone);
    // The tadpole (0.4 wide) clears the wall; the frog (0.5 wide) at the same centre does not.
    let at = Vec3::new(0.78, 64.05, 0.5);
    let id = world.add_mob("minecraft:tadpole", at);
    set_age(&mut world, id, TICKS_TO_BE_FROG - 1);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(grow(&mut cx), "the tadpole grew up");
    }
    let frog = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.type_id == frog_type())
        .expect("a frog");
    assert!(
        frog.base.pos.x < at.x,
        "the frog moved away from the wall: {}",
        frog.base.pos.x
    );
    assert!(
        frog.base.pos.x + f64::from(frog.base.width) / 2.0 <= 1.0 + 1.0e-9,
        "the frog's box clears the wall: right edge {}",
        frog.base.pos.x + f64::from(frog.base.width) / 2.0
    );
}

/// `Entity.fudgePositionAfterSizeChange` has no already-free exit: it searches from
/// the old centre and resets the position from the found centre, so in open water
/// the frog centres on the tadpole's centre (down by half the height growth).
#[test]
fn m11d_fr_a_tadpole_growing_in_open_water_centres_on_the_old_centre() {
    let mut world = MemoryWorld::new();
    let at = Vec3::new(0.5, 64.0, 0.5);
    let id = world.add_mob("minecraft:tadpole", at);
    let prev_height = world.context_ref().entities.get(id).unwrap().base.height;
    set_age(&mut world, id, TICKS_TO_BE_FROG - 1);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(grow(&mut cx), "the tadpole grew up");
    }
    let frog = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.type_id == frog_type())
        .expect("a frog");
    let centre_y = at.y + f64::from(prev_height) / 2.0;
    assert_eq!(
        frog.base.pos.y,
        centre_y - f64::from(frog.base.height) / 2.0,
        "the frog's centre is the tadpole's centre"
    );
    assert_eq!(frog.base.pos.x, at.x);
    assert_eq!(frog.base.pos.z, at.z);
}

/// On a floor the same search lands the frog's feet back on the floor (the found
/// centre is the lowest free one, one half frog-height above the floor).
#[test]
fn m11d_fr_a_tadpole_growing_on_a_floor_keeps_its_feet_on_the_floor() {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    let at = Vec3::new(0.5, 64.0, 0.5);
    let id = world.add_mob("minecraft:tadpole", at);
    set_age(&mut world, id, TICKS_TO_BE_FROG - 1);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(grow(&mut cx), "the tadpole grew up");
    }
    let frog = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.type_id == frog_type())
        .expect("a frog");
    assert_eq!(frog.base.pos.y, 64.0, "the feet stay on the floor");
    assert_eq!(frog.base.pos.x, at.x);
    assert_eq!(frog.base.pos.z, at.z);
}

/// With no free spot at the new height (the pocket between floor and slab is
/// exactly the frog-height point, which the grid cannot hold), the second search
/// at the old height on the centre plane lands the frog at
/// `centre - old height / 2 + 1e-6`.
#[test]
fn m11d_fr_a_tadpole_growing_under_a_slab_uses_the_flat_search() {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    let top_slab = plank_data::blocks::block("minecraft:stone_slab")
        .unwrap()
        .state_with(&[("type", "top")])
        .unwrap();
    world.put(plank_types::BlockPos::new(0, 64, 0), top_slab);
    let at = Vec3::new(0.5, 64.0, 0.5);
    let id = world.add_mob("minecraft:tadpole", at);
    let prev_height = world.context_ref().entities.get(id).unwrap().base.height;
    set_age(&mut world, id, TICKS_TO_BE_FROG - 1);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        assert!(grow(&mut cx), "the tadpole grew up");
    }
    let frog = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.type_id == frog_type())
        .expect("a frog");
    let centre_y = at.y + f64::from(prev_height) / 2.0;
    assert_eq!(
        frog.base.pos.y,
        centre_y - f64::from(prev_height) / 2.0 + 1.0e-6,
        "the flat search's epsilon landing"
    );
}

#[test]
fn m11d_fr_tadpole_eats_frog_food_to_grow_faster() {
    let (mut world, id) = world_with(item("minecraft:slime_ball"));
    let result = interact(&mut world, id, Hand::Main);
    assert_eq!(result, InteractionResult::Success(SwingSource::Server));
    // A tenth of the remaining seconds: 24000 ticks = 1200 s, a tenth is 120 s = 2400 ticks.
    assert_eq!(age(&world, id), 2400);

    // Another item passes to the bucket or breeding core.
    let (mut world, id) = world_with(item("minecraft:carrot"));
    assert_eq!(
        interact(&mut world, id, Hand::Main),
        InteractionResult::Pass
    );
    assert_eq!(age(&world, id), 0);
}

#[test]
fn m11d_fr_tadpole_spawn_rule_needs_a_valid_floor() {
    let mut world = MemoryWorld::new();
    let pos = plank_types::BlockPos::new(0, 64, 0);
    let below = plank_types::BlockPos::new(0, 63, 0);
    // `Mob.checkMobSpawnRules`: the block below must be a valid spawn floor; the position's
    // own block is not part of the rule (the oracle spawns a tadpole on grass).
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(below, stone);
    assert!(check_spawn_rules(&world, pos));
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    world.put(below, water);
    assert!(!check_spawn_rules(&world, pos));
    world.put(below, stone);
    world.put(pos, water);
    assert!(check_spawn_rules(&world, pos));
}

#[test]
fn m11d_fr_tadpole_sounds() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:tadpole", AT);
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    let set = sounds(mob.as_ref());
    assert_eq!(set.ambient, None);
    assert_eq!(set.hurt, sound_id("minecraft:entity.tadpole.hurt"));
    assert_eq!(set.death, sound_id("minecraft:entity.tadpole.death"));
    assert_eq!(set.step, None);
}

/// The tadpole extends `AbstractFish`, so its `travelInWater` is the fish's; its move
/// control is the smooth swimming one, not `FishMoveControl`.
#[test]
fn m11d_fr_tadpole_travels_like_a_fish() {
    use crate::entity::mob::kinds::fish::{is_fish, travels_like_fish};
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:tadpole", AT);
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("not a mob")
    };
    assert!(travels_like_fish(&mob.species));
    assert!(!is_fish(&mob.species));
}
