//! Leads on boats and rafts: the player's click, the fence knot, and what a boat that is
//! destroyed, or that holds another creature, leaves behind.

use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use crate::entity::leash::{Holder, LeashData};
use crate::entity::mob::leash;
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::living::damage::DamageSource;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;
const PLAYER_UUID: u128 = 0x51;
const OTHER: u128 = 0x52;
const FENCE: BlockPos = BlockPos::new(2, 64, 2);

fn flat() -> MemoryWorld {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut world = MemoryWorld::new();
    world.context().rules.entity_drops = true;
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -4..24 {
        for z in -4..6 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let fence = plank_data::blocks::default_state("minecraft:oak_fence").unwrap();
    world.put(FENCE, fence);
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 0.5));
    facts.uuid = PLAYER_UUID;
    world.add_player(facts);
    world
}

fn boat_named(world: &mut MemoryWorld, name: &str, x: f64) -> i32 {
    use crate::entity::nbt::{Decoded, decode};
    use plank_nbt::{Compound, Tag};
    let pos = [x, 64.0, 0.5].map(Tag::Double).to_vec();
    let id = world.context().entity_ids.next();
    let stored = Compound::new()
        .with("id", name)
        .with("Pos", Tag::List(pos))
        .with("UUID", Tag::IntArray(vec![7, 7, 7, id]));
    let Decoded::Record(record) = decode(&stored) else {
        panic!("a record: {name}");
    };
    let mut entity = *record;
    entity.base.id = id;
    world.context().entities.add(entity)
}

fn boat(world: &mut MemoryWorld, x: f64) -> i32 {
    boat_named(world, "minecraft:oak_boat", x)
}

fn boat_names() -> Vec<String> {
    let mut names = Vec::new();
    for wood in [
        "oak", "spruce", "birch", "jungle", "acacia", "cherry", "dark_oak", "pale_oak", "mangrove",
        "poplar",
    ] {
        names.push(format!("minecraft:{wood}_boat"));
        names.push(format!("minecraft:{wood}_chest_boat"));
    }
    names.push("minecraft:bamboo_raft".to_owned());
    names.push("minecraft:bamboo_chest_raft".to_owned());
    names
}

fn holder_of(world: &MemoryWorld, id: i32) -> Option<Holder> {
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Vehicle(vehicle) => vehicle.leash.as_ref().and_then(LeashData::holder),
        EntityKind::Mob(mob) => mob.mob.leash.as_ref().and_then(LeashData::holder),
        _ => None,
    }
}

fn dropped(world: &MemoryWorld, name: &str) -> usize {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| match &entity.kind {
            EntityKind::Item(item) => item.stack().item().name() == name,
            _ => false,
        })
        .count()
}

/// A click of the player on `id` holding `item`.
fn click(
    world: &mut MemoryWorld,
    id: i32,
    item: &str,
    sneaking: bool,
) -> Option<leash::LeashOutcome> {
    let stack = ItemId::from_name(item).map_or_else(ItemStack::default, |id| ItemStack::of(id, 1));
    leash::interact(
        world,
        id,
        EntityRef::Player(PLAYER),
        PLAYER_UUID,
        sneaking,
        true,
        &stack,
    )
}

fn set_holder(world: &mut MemoryWorld, id: i32, holder: Holder) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Vehicle(vehicle) = &mut entity.kind else {
        panic!("a vehicle");
    };
    let mut data = LeashData::new(holder);
    data.mark_resolved();
    vehicle.leash = Some(data);
}

#[test]
fn a_lead_ties_every_boat_and_raft_to_the_player_and_a_second_click_frees_it() {
    for name in boat_names() {
        let mut world = flat();
        let id = boat_named(&mut world, &name, 2.0);
        let tied = click(&mut world, id, "minecraft:lead", false);
        assert!(tied.is_some_and(|outcome| outcome.tied), "{name}: {tied:?}");
        assert_eq!(
            holder_of(&world, id),
            Some(Holder::Entity(PLAYER_UUID)),
            "{name}"
        );
        let freed = click(&mut world, id, "minecraft:air", false);
        assert!(
            freed.is_some_and(|outcome| outcome.result.consumes_action()),
            "{name}: {freed:?}"
        );
        assert_eq!(holder_of(&world, id), None, "{name}");
        assert_eq!(dropped(&world, "minecraft:lead"), 1, "{name}");
    }
}

/// Another player's lead keeps the click for the boat's own use, and a boat 13 blocks away
/// (past the 12 where the lead breaks) is not taken.
#[test]
fn a_lead_takes_neither_a_held_boat_nor_one_out_of_reach() {
    let mut world = flat();
    let held = boat(&mut world, 2.0);
    let mut facts = PlayerFacts::standing(PLAYER + 1, Vec3::new(1.5, 64.0, 1.5));
    facts.uuid = OTHER;
    world.add_player(facts);
    set_holder(&mut world, held, Holder::Entity(OTHER));
    let outcome = click(&mut world, held, "minecraft:lead", false);
    assert!(
        outcome.is_none_or(|outcome| !outcome.result.consumes_action()),
        "{outcome:?}"
    );
    assert_eq!(holder_of(&world, held), Some(Holder::Entity(OTHER)));

    let far = boat(&mut world, 13.6);
    let outcome = click(&mut world, far, "minecraft:lead", false);
    assert!(outcome.is_none_or(|outcome| !outcome.tied), "{outcome:?}");
    assert_eq!(holder_of(&world, far), None);
}

#[test]
fn a_held_boat_is_tied_to_a_fence_and_taken_back() {
    let mut world = flat();
    let id = boat(&mut world, 2.0);
    set_holder(&mut world, id, Holder::Entity(PLAYER_UUID));
    assert!(leash::bind_player_mobs(&mut world, PLAYER_UUID, FENCE));
    assert_eq!(holder_of(&world, id), Some(Holder::Knot(FENCE)));
    let knot = leash::find_knot(&world, FENCE).expect("a knot");
    assert!(leash::interact_knot(
        &mut world,
        knot,
        EntityRef::Player(PLAYER),
        false,
        true
    ));
    assert_eq!(holder_of(&world, id), Some(Holder::Entity(PLAYER_UUID)));
    assert!(
        leash::find_knot(&world, FENCE).is_none(),
        "an empty knot goes"
    );
}

/// Sneaking on a boat hands it what the player holds: an animal and another boat.
#[test]
fn a_held_animal_and_a_held_boat_are_passed_to_a_boat() {
    let mut world = flat();
    let target = boat(&mut world, 2.0);
    let other = boat(&mut world, 5.0);
    let cow = world.add_mob("minecraft:cow", Vec3::new(1.5, 64.0, 2.5));
    set_holder(&mut world, other, Holder::Entity(PLAYER_UUID));
    assert!(leash::set_leashed_to(
        &mut world,
        cow,
        EntityRef::Player(PLAYER)
    ));
    let outcome = click(&mut world, target, "minecraft:air", true);
    assert!(
        outcome.is_some_and(|outcome| outcome.result.consumes_action()),
        "{outcome:?}"
    );
    let uuid = world.context_ref().entities.get(target).unwrap().base.uuid;
    assert_eq!(holder_of(&world, cow), Some(Holder::Entity(uuid)));
    assert_eq!(holder_of(&world, other), Some(Holder::Entity(uuid)));
    assert_eq!(holder_of(&world, target), None);
}

/// Every way a boat is destroyed drops one lead and empties the knot; an unload keeps the
/// leash and drops nothing.
#[test]
fn a_destroyed_leashed_boat_drops_one_lead_and_its_knot_goes() {
    #[derive(Debug, Clone, Copy)]
    enum Way {
        Hit,
        CreativeHit,
        Kill,
        Discard,
        Unload,
    }
    for way in [
        Way::Hit,
        Way::CreativeHit,
        Way::Kill,
        Way::Discard,
        Way::Unload,
    ] {
        let mut world = flat();
        let id = boat(&mut world, 2.0);
        leash::get_or_create_knot(&mut world, FENCE).expect("a knot");
        set_holder(&mut world, id, Holder::Knot(FENCE));
        let source = DamageSource::of("minecraft:player_attack");
        match way {
            Way::Hit => {
                super::tick::hurt(&mut world, id, &source, 10.0, false);
            }
            Way::CreativeHit => {
                super::tick::hurt(&mut world, id, &source, 1.0, true);
            }
            Way::Kill => {
                remove_entity(&mut world, id, RemovalReason::Killed);
            }
            Way::Discard => {
                remove_entity(&mut world, id, RemovalReason::Discarded);
            }
            Way::Unload => {
                remove_entity(&mut world, id, RemovalReason::UnloadedToChunk);
            }
        }
        assert!(world.context_ref().entities.get(id).is_none(), "{way:?}");
        let destroyed = !matches!(way, Way::Unload);
        assert_eq!(
            dropped(&world, "minecraft:lead"),
            usize::from(destroyed),
            "{way:?}"
        );
        assert_eq!(
            leash::find_knot(&world, FENCE).is_none(),
            destroyed,
            "{way:?}"
        );
    }
}

/// A boat that holds a creature and is destroyed lets it go.
#[test]
fn a_destroyed_boat_releases_what_it_held() {
    let mut world = flat();
    let id = boat(&mut world, 2.0);
    let cow = world.add_mob("minecraft:cow", Vec3::new(4.5, 64.0, 0.5));
    assert!(leash::set_leashed_to(
        &mut world,
        cow,
        EntityRef::Stored(id)
    ));
    world.step(1);
    remove_entity(&mut world, id, RemovalReason::Killed);
    world.step(2);
    assert_eq!(holder_of(&world, cow), None);
    assert_eq!(dropped(&world, "minecraft:lead"), 1);
}

/// A saved lead to a fence, boat or creature, tells the viewers of its link once the knot is
/// there, and only once.
#[test]
fn a_saved_lead_to_a_fence_is_linked_on_the_first_tick() {
    use crate::entity::events::EntityEvent;

    let mut world = flat();
    let first = boat(&mut world, 2.0);
    let second = boat(&mut world, 3.5);
    for id in [first, second] {
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Vehicle(vehicle) = &mut entity.kind else {
            panic!("a vehicle");
        };
        // As after a load: the saved block, not yet resolved.
        let saved = plank_nbt::Tag::IntArray(vec![FENCE.x, FENCE.y, FENCE.z]);
        vehicle.leash = Some(LeashData::from_tag(&saved));
    }
    world.context().events.entities.take();
    world.step(3);
    let knot = leash::find_knot(&world, FENCE).expect("a knot");
    for id in [first, second] {
        let links = world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter(|event| {
                matches!(event, EntityEvent::LeashLink { id: of, holder }
                    if *of == id && *holder == knot)
            })
            .count();
        assert_eq!(links, 1, "boat {id}");
    }
}
