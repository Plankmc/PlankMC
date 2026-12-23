//! The vehicle seam's focused tests (`m11d_seam_vehicle_*`): the live dispatch of a stored
//! boat and minecart, the M10 bytes and metadata captures, the tick under the activation
//! rules, the damage rules and the passenger/leash ownership.

use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::nbt;
use super::record::{BoatWood, MinecartKind, Vehicle, VehicleKind};
use super::tick;
use crate::entity::nbt::{Decoded, decode as decode_entity, encode as encode_entity, encode_root};
use crate::entity::players::NoPlayers;
use crate::entity::static_entity::StaticValue;
use crate::entity::{EntityKind, mount, tick_entities};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

fn doubles(v: [f64; 3]) -> Tag {
    Tag::List(v.iter().map(|&c| Tag::Double(c)).collect())
}

fn stored(id: &str) -> Compound {
    Compound::new()
        .with("id", id)
        .with("Pos", doubles([0.5, -60.0, 0.5]))
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
}

fn bytes(compound: &Compound) -> Vec<u8> {
    plank_nbt::to_network_bytes(&Tag::Compound(compound.clone())).unwrap()
}

fn vehicle_of(stored: &Compound) -> Vehicle {
    nbt::decode(stored).expect("a vehicle")
}

/// Every modern boat and minecart type name.
fn vehicle_names() -> Vec<String> {
    let mut names = Vec::new();
    for wood in [
        "acacia", "bamboo", "birch", "cherry", "dark_oak", "jungle", "mangrove", "oak", "pale_oak",
        "poplar", "spruce",
    ] {
        if wood == "bamboo" {
            names.push("minecraft:bamboo_raft".to_owned());
            names.push("minecraft:bamboo_chest_raft".to_owned());
        } else {
            names.push(format!("minecraft:{wood}_boat"));
            names.push(format!("minecraft:{wood}_chest_boat"));
        }
    }
    for cart in [
        "minecart",
        "chest_minecart",
        "furnace_minecart",
        "hopper_minecart",
        "tnt_minecart",
        "spawner_minecart",
        "command_block_minecart",
    ] {
        names.push(format!("minecraft:{cart}"));
    }
    names
}

/// Adds a stored entity to `world` through the live disk dispatch, returning its id.
fn spawn(world: &mut MemoryWorld, stored: &Compound) -> i32 {
    let Decoded::Record(record) = decode_entity(stored) else {
        panic!("a record: {stored:?}");
    };
    let mut entity = *record;
    entity.base.id = world.context().entity_ids.next();
    world.context().entities.add(entity)
}

// =============================================================================================
// Dispatch: a stored boat and minecart are live vehicle records
// =============================================================================================

/// Every M10 stored boat and minecart shape decodes to a vehicle record through the shared
/// entity codec and re-encodes byte for byte (the M10 static fixtures keep passing through
/// the live path).
#[test]
fn m11d_seam_vehicle_dispatch_keeps_the_m10_bytes() {
    for name in vehicle_names() {
        let stored = stored(&name);
        let Decoded::Record(entity) = decode_entity(&stored) else {
            panic!("{name}: a record");
        };
        assert!(
            matches!(entity.kind, EntityKind::Vehicle(_)),
            "{name}: {:?}",
            entity.kind
        );
        let encoded = encode_entity(&entity).expect("a saved vehicle");
        // A command cart gains its `BaseCommandBlock` defaults on save (they are always
        // written); every other shape keeps its bytes.
        let mut expected = stored.clone();
        if name == "minecraft:command_block_minecart" {
            expected.insert("Command", Tag::String(String::new()));
            expected.insert("SuccessCount", Tag::Int(0));
            expected.insert("TrackOutput", Tag::Byte(1));
            expected.insert("UpdateLastExecution", Tag::Byte(1));
        }
        assert_eq!(bytes(&encoded), bytes(&expected), "{name}");
    }
}

/// A vehicle without a `Pos` stays opaque (the entity loader requires it), and the static
/// path no longer claims the vehicle classes.
#[test]
fn m11d_seam_vehicle_needs_a_position_and_leaves_the_static_path() {
    let no_pos = Compound::new()
        .with("id", "minecraft:oak_boat")
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]));
    assert!(matches!(decode_entity(&no_pos), Decoded::Opaque(_)));
    assert!(
        crate::entity::static_entity::decode(&stored("minecraft:oak_boat")).is_none(),
        "the static path does not decode a boat"
    );
    assert!(
        crate::entity::static_entity::decode(&stored("minecraft:minecart")).is_none(),
        "the static path does not decode a minecart"
    );
}

/// A live vehicle saves its common keys from the base when they changed and keeps every
/// stored key otherwise: the position follows a server-side move, and an untouched stored
/// key keeps its exact tag type and position.
#[test]
fn m11d_seam_vehicle_common_bridge_writes_only_changes() {
    let mut stored = stored("minecraft:oak_boat")
        .with("Motion", Tag::List(vec![Tag::Float(0.0); 3]))
        .with("CustomName", "Ferry");
    let Decoded::Record(mut entity) = decode_entity(&stored) else {
        panic!("a record");
    };
    assert_eq!(bytes(&encode_entity(&entity).unwrap()), bytes(&stored));
    entity.base.pos = Vec3::new(4.5, -59.0, 2.5);
    entity.base.on_ground = true;
    let saved = encode_entity(&entity).unwrap();
    assert_eq!(saved.numbers("Pos").unwrap(), [4.5, -59.0, 2.5]);
    assert_eq!(saved.boolean("OnGround"), Some(true));
    // The stored float Motion list and the name are untouched, in place.
    assert!(
        matches!(saved.get("Motion"), Some(Tag::List(list)) if matches!(list[0], Tag::Float(_)))
    );
    assert_eq!(saved.string("CustomName"), Some("Ferry"));
    // Re-bridging the same base writes nothing new.
    stored = saved.clone();
    let Decoded::Record(mut again) = decode_entity(&stored) else {
        panic!("a record");
    };
    again.base.pos = Vec3::new(9.5, -50.0, 0.5);
    assert_eq!(
        encode_entity(&again).unwrap().numbers("Pos").unwrap(),
        [9.5, -50.0, 0.5]
    );
}

// =============================================================================================
// Metadata: the M10 captures
// =============================================================================================

/// D41 (M10 W4 capture): a minecart's custom display block (a block state string: Paper
/// ignores a `{Name}` compound) and offset; a command block minecart's command; a furnace
/// minecart's fuel flag comes from its tick (never shown).
#[test]
fn m11d_seam_vehicle_minecart_metadata() {
    let type_of = |name: &str| crate::entity::types::type_id(name).unwrap();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let cart = stored("minecraft:minecart")
        .with("DisplayState", "minecraft:stone")
        .with("DisplayOffset", 3_i32);
    assert_eq!(
        vehicle_of(&cart).synched_values(type_of("minecraft:minecart")),
        [
            (
                11,
                crate::entity::static_entity::StaticValue::OptionalBlockState(Some(stone))
            ),
            (12, crate::entity::static_entity::StaticValue::Int(3))
        ]
    );
    let furnace =
        crate::entity::nbt::parse_state("minecraft:furnace[facing=east,lit=true]").unwrap();
    let cart = stored("minecraft:minecart")
        .with("DisplayState", "minecraft:furnace[facing=east,lit=true]");
    assert_eq!(
        vehicle_of(&cart).synched_values(type_of("minecraft:minecart")),
        [(11, StaticValue::OptionalBlockState(Some(furnace)))]
    );
    // The capture's summon: the compound is ignored, the offset is shown.
    let cart = stored("minecraft:minecart")
        .with(
            "DisplayState",
            Compound::new().with("Name", "minecraft:stone"),
        )
        .with("DisplayOffset", 3_i32);
    assert_eq!(
        vehicle_of(&cart).synched_values(type_of("minecraft:minecart")),
        [(12, StaticValue::Int(3))]
    );
    // The offset only differs from the type's own default (6 for a furnace minecart).
    let fuelled = stored("minecraft:furnace_minecart")
        .with("Fuel", 100_i16)
        .with("DisplayOffset", 6_i32);
    assert!(
        vehicle_of(&fuelled)
            .synched_values(type_of("minecraft:furnace_minecart"))
            .is_empty()
    );
    let command = stored("minecraft:command_block_minecart").with("Command", "say hi");
    assert_eq!(
        vehicle_of(&command).synched_values(type_of("minecraft:command_block_minecart")),
        [(13, StaticValue::String("say hi".into()))]
    );
    // The synched last output follows the track switch: untracked, the cart syncs the
    // empty output (the default, so nothing differing is sent).
    let tracked = stored("minecraft:command_block_minecart")
        .with("LastOutput", "done")
        .with("TrackOutput", true);
    assert!(
        vehicle_of(&tracked)
            .named_values(type_of("minecraft:command_block_minecart"))
            .iter()
            .any(|(name, _)| *name == "DATA_ID_LAST_OUTPUT"),
        "tracked output is synched"
    );
    let untracked = stored("minecraft:command_block_minecart")
        .with("LastOutput", "done")
        .with("TrackOutput", false);
    assert!(
        vehicle_of(&untracked)
            .named_values(type_of("minecraft:command_block_minecart"))
            .iter()
            .any(|(name, value)| *name == "DATA_ID_LAST_OUTPUT"
                && *value == StaticValue::Component(Tag::String(String::new()))),
        "untracked output synchs as the empty default (the pairing omits it)"
    );
    assert!(
        vehicle_of(&stored("minecraft:chest_minecart"))
            .synched_values(type_of("minecraft:chest_minecart"))
            .is_empty()
    );
}

/// D41: boats, chest boats and rafts show their common keys only (bubble time, paddles and
/// damage at their defaults); a named boat shows its name, and a boat does not read
/// `Invisible`.
#[test]
fn m11d_seam_vehicle_boat_metadata() {
    let type_of = |name: &str| crate::entity::types::type_id(name).unwrap();
    for name in [
        "minecraft:oak_boat",
        "minecraft:oak_chest_boat",
        "minecraft:bamboo_raft",
    ] {
        let boat = stored(name).with("Items", Tag::List(Vec::new()));
        assert!(
            vehicle_of(&boat).synched_values(type_of(name)).is_empty(),
            "{name}"
        );
    }
    let named = stored("minecraft:oak_boat")
        .with("CustomName", "Ferry")
        .with("Silent", true)
        .with("NoGravity", true);
    assert_eq!(
        vehicle_of(&named).synched_values(type_of("minecraft:oak_boat")),
        [
            (
                2,
                StaticValue::OptionalComponent(Tag::String("Ferry".into()))
            ),
            (4, StaticValue::Boolean(true)),
            (5, StaticValue::Boolean(true)),
        ]
    );
    let invisible = stored("minecraft:oak_boat").with("Invisible", true);
    assert!(
        vehicle_of(&invisible)
            .synched_values(type_of("minecraft:oak_boat"))
            .is_empty()
    );
}

// =============================================================================================
// Tick and activation
// =============================================================================================

/// A boat ticks with no player anywhere: Paper's activation range never throttles a boat or
/// minecart, so the shared tick prologue (hurt wobble, damage decay) runs every tick.
#[test]
fn m11d_seam_vehicle_ticks_outside_every_activation_range() {
    let mut world = MemoryWorld::new();
    let id = spawn(&mut world, &stored("minecraft:oak_boat"));
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Vehicle(vehicle) = &mut entity.kind else {
            panic!("a vehicle");
        };
        vehicle.hurt_time = 10;
        vehicle.damage = 5.0;
    }
    let mut players = NoPlayers;
    for expected in [(9, 4.0), (8, 3.0), (7, 2.0)] {
        tick_entities(&mut world, &mut players);
        let entity = world.context().entities.get(id).unwrap();
        let EntityKind::Vehicle(vehicle) = &entity.kind else {
            panic!("a vehicle");
        };
        assert_eq!((vehicle.hurt_time, vehicle.damage), expected);
    }
}

// =============================================================================================
// Damage and the hurt metadata
// =============================================================================================
/// Starts a bare boat in a fresh world, returning the world and its id.
fn boat_world() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    world.context().rules.entity_drops = true;
    let id = spawn(&mut world, &stored("minecraft:oak_boat"));
    (world, id)
}

fn hurt_values(
    world: &MemoryWorld,
    id: i32,
) -> Vec<(u8, crate::entity::static_entity::StaticValue)> {
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        panic!("a vehicle");
    };
    vehicle.synched_values(entity.base.type_id)
}

/// A hit flips the hurt direction, sets the wobble, grows the damage by ten times the amount
/// and shows all three in the metadata; the wobble and damage then decay.
#[test]
fn m11d_seam_vehicle_hurt_accumulates_and_shows() {
    let (mut world, id) = boat_world();
    let accepted = tick::hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        2.5,
        false,
    );
    assert!(accepted);
    assert_eq!(
        hurt_values(&world, id),
        [
            (8, StaticValue::Int(10)),
            (9, StaticValue::Int(-1)),
            (10, StaticValue::Float(25.0)),
        ]
    );
    // The base is marked: the tracker repeats the values and syncs the velocity.
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert!(base.needs_sync && base.sync_velocity);
    // A second hit accumulates (the wobble flips back to the default 1, which the
    // metadata omits like every default).
    assert!(tick::hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        1.0,
        false
    ));
    assert_eq!(
        hurt_values(&world, id),
        [(8, StaticValue::Int(10)), (10, StaticValue::Float(35.0))]
    );
}

/// Above 40 damage the vehicle is destroyed: removed from the store and its item dropped at
/// its position.
#[test]
fn m11d_seam_vehicle_destroy_above_40_drops_the_item() {
    let (mut world, id) = boat_world();
    assert!(tick::hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        3.5,
        false
    ));
    assert!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .is_alive()
    );
    assert!(tick::hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        0.6,
        false
    ));
    assert!(world.context_ref().entities.get(id).is_none());
    let dropped: Vec<String> = world
        .context_ref()
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Item(item) => Some(item.stack().item().name().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(dropped, ["minecraft:oak_boat"]);
}

/// A creative hit discards the vehicle at once, with no drop.
#[test]
fn m11d_seam_vehicle_creative_hit_discards() {
    let (mut world, id) = boat_world();
    assert!(tick::hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        0.1,
        true
    ));
    assert!(world.context_ref().entities.get(id).is_none());
    assert!(
        world
            .context_ref()
            .entities
            .iter()
            .all(|e| !matches!(e.kind, EntityKind::Item(_)))
    );
}

/// `hurtServer` posts `entity_damage` at the vehicle with the causing entity between the
/// damage update and the destroy branch: a light hit keeps it, an entity-less source
/// posts with no source, a refused hit posts nothing, and a destroying hit posts before
/// the vehicle goes.
#[test]
fn vehicle_hurt_posts_entity_damage() {
    use crate::entity::EntityRef;
    use crate::world::game_event::GameEvent;
    use plank_types::BlockPos;

    let (mut world, id) = boat_world();
    world.listen(BlockPos::new(0, -60, 0), 16);
    let mut attack = DamageSource::of("minecraft:player_attack");
    attack.direct = Some(EntityRef::Player(5));
    attack.causing = Some(EntityRef::Player(5));
    assert!(tick::hurt(&mut world, id, &attack, 1.0, false));
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ENTITY_DAMAGE]
    );
    assert_eq!(posts[0].origin, Vec3::new(0.5, -60.0, 0.5));
    assert_eq!(posts[0].context.source, Some(EntityRef::Player(5)));

    assert!(tick::hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:explosion"),
        1.0,
        false
    ));
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].context.source, None, "no causing entity");

    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .invulnerable = true;
    assert!(!tick::hurt(&mut world, id, &attack, 1.0, false));
    assert!(
        world.take_game_events().is_empty(),
        "a refused hit is silent"
    );

    let (mut world, id) = boat_world();
    world.listen(BlockPos::new(0, -60, 0), 16);
    assert!(tick::hurt(&mut world, id, &attack, 5.0, false));
    assert!(world.context_ref().entities.get(id).is_none());
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ENTITY_DAMAGE, GameEvent::ENTITY_DIE],
        "the destroying hit posts before the vehicle is killed"
    );
    assert_eq!(posts[1].origin, Vec3::new(0.5, -60.0, 0.5));
    assert_eq!(posts[1].context.source, Some(EntityRef::Stored(id)));
}

/// `AbstractBoat.onAboveBubbleColumn`: each of the two block effect passes of a tick gives a
/// column block one chance in a hundred of a `splash` at the boat, by the player steering
/// it; none under water.
#[test]
fn boat_over_a_bubble_column_posts_splashes() {
    use super::boat::bubble_step;
    use super::record::{BoatStatus, VehicleData};
    use crate::entity::EntityRef;
    use crate::util::java_random::JavaRandom;
    use crate::world::game_event::GameEvent;
    use plank_types::BlockPos;

    let column = plank_data::blocks::default_state("minecraft:bubble_column").unwrap();
    let column = crate::blocks::families::state::with_bool(column, "drag", false);
    let (mut world, id) = boat_world();
    world.listen(BlockPos::new(0, -56, 0), 16);
    let feet = Vec3::new(0.5, -60.0, 0.5);
    world.add_player(crate::world::PlayerFacts::standing(5, feet));
    let mut players = world.memory_players().clone();
    assert!(mount::mount_player(&mut world, &mut players, 5, id));
    // The column goes in after boarding: an eye in water refuses a passenger.
    world.put(BlockPos::new(0, -60, 0), column);
    let boat_pos = world.context_ref().entities.get(id).unwrap().base.pos;
    world.take_game_events();

    world.context().entity_random = JavaRandom::new(3);
    let mut expected = JavaRandom::new(3);
    let mut splashes = 0;
    for _ in 0..400 {
        let mut cx = tick::VehicleCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        bubble_step(&mut cx);
        for _pass in 0..2 {
            if expected.next_int(100) == 0 {
                // The sound's pitch and the particle's x and z.
                for _ in 0..3 {
                    expected.next_float();
                }
                splashes += 1;
            }
        }
    }
    assert!(splashes > 0);
    let posts = world.take_game_events();
    assert_eq!(posts.len(), splashes);
    for post in &posts {
        assert_eq!(post.event, GameEvent::SPLASH);
        assert_eq!(post.origin, boat_pos);
        assert_eq!(post.context.source, Some(EntityRef::Player(5)));
    }
    assert_eq!(
        world.context().entity_random.next_long(),
        expected.next_long()
    );

    // Under water: no draw and no event.
    if let Some(entity) = world.context().entities.get_mut(id)
        && let EntityKind::Vehicle(vehicle) = &mut entity.kind
        && let VehicleData::Boat(data) = &mut vehicle.data
    {
        data.status = Some(BoatStatus::UnderWater);
    }
    world.context().entity_random = JavaRandom::new(3);
    for _ in 0..50 {
        let mut cx = tick::VehicleCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        bubble_step(&mut cx);
    }
    assert!(world.take_game_events().is_empty());
    assert_eq!(
        world.context().entity_random.next_long(),
        JavaRandom::new(3).next_long()
    );
}

/// An invulnerable vehicle refuses a normal source but a creative hit goes through; a hit on
/// a removed id answers true with no change (vanilla).
#[test]
fn m11d_seam_vehicle_invulnerable_and_removed() {
    let (mut world, id) = boat_world();
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .invulnerable = true;
    assert!(!tick::hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        1.0,
        false
    ));
    assert!(world.context_ref().entities.get(id).is_some());
    assert!(tick::hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        1.0,
        true
    ));
    assert!(world.context_ref().entities.get(id).is_none());
    // The id left the store: there is nothing left to hurt.
    assert!(!tick::hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:player_attack"),
        1.0,
        false
    ));
}

/// The generic non-living hurt path (an explosion, contact or fire) reaches the vehicle
/// damage rules instead of the item/orb one.
#[test]
fn m11d_seam_vehicle_generic_hurt_reaches_the_vehicle() {
    let (mut world, id) = boat_world();
    let accepted = crate::entity::physics::inside::hurt_stored(
        &mut world,
        id,
        &DamageSource::of("minecraft:explosion"),
        2.0,
    );
    assert!(accepted);
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        panic!("a vehicle");
    };
    assert_eq!(
        (vehicle.damage, vehicle.hurt_time, vehicle.hurt_dir),
        (20.0, 10, -1)
    );
}

// =============================================================================================
// Passengers and leash: the base graph is the single live authority
// =============================================================================================

fn zombie_passenger() -> Compound {
    Compound::new()
        .with("id", "minecraft:zombie")
        .with("Pos", doubles([0.5, -60.0, 0.5]))
        .with("UUID", Tag::IntArray(vec![9, 9, 9, 9]))
}

/// A stored rider becomes a record at load, links through the base, and the root save writes
/// the passenger list once, from the live graph. A player id (never a stored record) is
/// skipped.
#[test]
fn m11d_seam_vehicle_passengers_are_the_base_graph() {
    let stored_boat = stored("minecraft:oak_boat").with(
        "Passengers",
        Tag::List(vec![Tag::Compound(zombie_passenger())]),
    );
    let Decoded::Record(record) = decode_entity(&stored_boat) else {
        panic!("a record");
    };
    let mut boat = *record;
    assert_eq!(boat.base.passengers.len(), 1, "the opaque list");
    assert!(boat.base.passenger_ids.is_empty(), "no live ids yet");
    let mut riders = crate::entity::nbt::take_passenger_records(
        &mut boat,
        &mut crate::util::java_random::JavaRandom::new(0),
    );
    assert_eq!(riders.len(), 1);
    let mut zombie = riders.pop().unwrap();
    zombie.base.id = 2;
    boat.base.id = 1;
    mount::link(&mut zombie, &mut boat);
    assert_eq!(boat.base.passenger_ids, [2]);
    assert!(boat.base.passengers.is_empty(), "the rider is live now");

    let root_save = |boat: &crate::entity::Entity, zombie: &crate::entity::Entity| {
        let lookup = |id: i32| (id == 2).then_some(zombie);
        encode_root(boat, &lookup).expect("saved")
    };
    let saved = root_save(&boat, &zombie);
    let passengers = saved.list("Passengers").expect("the list");
    assert_eq!(passengers.len(), 1);
    let Tag::Compound(rider) = &passengers[0] else {
        panic!("a compound");
    };
    assert_eq!(rider.string("id"), Some("minecraft:zombie"));

    // A player id has no stored record: nothing serializes.
    boat.base.passenger_ids.push(99);
    let saved = root_save(&boat, &zombie);
    assert_eq!(saved.list("Passengers").map(<[Tag]>::len), Some(1));

    // A detached rider is not resurrected: the stored list is rebuilt, not appended to.
    boat.base.passenger_ids.clear();
    let saved = root_save(&boat, &zombie);
    assert!(saved.get("Passengers").is_none(), "{saved:?}");

    // A player compound left in the opaque stored list is never written back.
    let player = Compound::new()
        .with("id", "minecraft:player")
        .with("Pos", doubles([0.5, -60.0, 0.5]));
    let with_player =
        stored("minecraft:oak_boat").with("Passengers", Tag::List(vec![Tag::Compound(player)]));
    let Decoded::Record(mut boat) = decode_entity(&with_player) else {
        panic!("a record");
    };
    boat.base.id = 1;
    assert_eq!(boat.base.passengers.len(), 1, "the player stays opaque");
    let saved = root_save(&boat, &zombie);
    assert!(saved.get("Passengers").is_none(), "{saved:?}");
}

/// A boat's `leash` is typed on the vehicle record in both saved forms (an entity UUID
/// compound and a knot block position), round trips losslessly, and a changed or cleared
/// holder is written or removed.
#[test]
fn m11d_seam_vehicle_leash_round_trips() {
    use crate::entity::leash::Holder;

    let entity_form = Tag::Compound(Compound::new().with("UUID", Tag::IntArray(vec![5, 6, 7, 8])));
    let knot_form = Tag::IntArray(vec![6, -60, 4]);
    for leash in [entity_form, knot_form] {
        let stored = stored("minecraft:oak_boat").with("leash", leash.clone());
        let Decoded::Record(entity) = decode_entity(&stored) else {
            panic!("a record");
        };
        assert_eq!(bytes(&encode_entity(&entity).unwrap()), bytes(&stored));
        let EntityKind::Vehicle(vehicle) = &entity.kind else {
            panic!("a vehicle");
        };
        let data = vehicle.leash.clone().expect("a leash");
        assert!(data.is_valid(), "{leash:?}");
        assert_eq!(data.to_tag(), Some(leash));
    }

    // A changed holder writes the canonical form in place; a cleared one removes the key.
    let stored = stored("minecraft:oak_boat").with(
        "leash",
        Tag::Compound(Compound::new().with("UUID", Tag::IntArray(vec![5, 6, 7, 8]))),
    );
    let mut vehicle = vehicle_of(&stored);
    vehicle
        .leash
        .as_mut()
        .unwrap()
        .set_holder(Some(Holder::Knot(plank_types::BlockPos::new(1, 2, 3))));
    let saved = nbt::encode(&vehicle);
    assert_eq!(saved.get("leash"), Some(&Tag::IntArray(vec![1, 2, 3])));
    vehicle.leash = None;
    let saved = nbt::encode(&vehicle);
    assert!(!saved.contains_key("leash"));
}

/// The record's drop item follows the kind.
#[test]
fn m11d_seam_vehicle_drop_items() {
    assert_eq!(
        vehicle_of(&stored("minecraft:oak_chest_boat"))
            .kind
            .drop_item(),
        "minecraft:oak_chest_boat"
    );
    assert_eq!(
        vehicle_of(&stored("minecraft:bamboo_raft"))
            .kind
            .drop_item(),
        "minecraft:bamboo_raft"
    );
    assert_eq!(
        vehicle_of(&stored("minecraft:bamboo_chest_raft"))
            .kind
            .drop_item(),
        "minecraft:bamboo_chest_raft"
    );
    for (name, kind) in [
        ("minecraft:minecart", MinecartKind::Rideable),
        ("minecraft:chest_minecart", MinecartKind::Chest),
        ("minecraft:furnace_minecart", MinecartKind::Furnace),
        ("minecraft:hopper_minecart", MinecartKind::Hopper),
        ("minecraft:tnt_minecart", MinecartKind::Tnt),
    ] {
        assert_eq!(
            vehicle_of(&stored(name)).kind,
            VehicleKind::Minecart(kind),
            "{name}"
        );
    }
    assert_eq!(
        vehicle_of(&stored("minecraft:spawner_minecart"))
            .kind
            .drop_item(),
        "minecraft:minecart"
    );
    assert_eq!(
        vehicle_of(&stored("minecraft:command_block_minecart"))
            .kind
            .drop_item(),
        "minecraft:minecart"
    );
}

/// The kind of every wood and family is read from the entity type name.
#[test]
fn m11d_seam_vehicle_kinds_from_names() {
    for name in vehicle_names() {
        let stored = stored(&name);
        let vehicle = vehicle_of(&stored);
        assert_eq!(
            Some(vehicle.kind),
            VehicleKind::of_name(&name),
            "{name}: {:?}",
            vehicle.kind
        );
        if let VehicleKind::Boat { wood, .. } = vehicle.kind {
            assert_eq!(BoatWood::from_name(wood.name()), Some(wood), "{name}");
        }
    }
    assert_eq!(
        vehicle_of(&stored("minecraft:oak_boat")).kind,
        VehicleKind::Boat {
            wood: BoatWood::Oak,
            chest: false
        }
    );
    assert_eq!(
        vehicle_of(&stored("minecraft:oak_chest_boat")).kind,
        VehicleKind::Boat {
            wood: BoatWood::Oak,
            chest: true
        }
    );
}

// =============================================================================================
// The leash tick
// =============================================================================================

/// The vehicle `id`'s leash data.
fn vehicle_leash(world: &MemoryWorld, id: i32) -> Option<crate::entity::leash::LeashData> {
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Vehicle(vehicle) = &entity.kind else {
        panic!("a vehicle");
    };
    vehicle.leash.clone()
}

/// Stores the vehicle `id`'s leash data.
fn set_vehicle_leash(
    world: &mut MemoryWorld,
    id: i32,
    data: Option<crate::entity::leash::LeashData>,
) {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Vehicle(vehicle) = &mut entity.kind else {
        panic!("a vehicle");
    };
    vehicle.leash = data;
}

/// The lead stacks among the dropped item entities.
fn dropped_leads(world: &MemoryWorld) -> usize {
    world
        .context_ref()
        .entities
        .iter()
        .filter(|entity| match &entity.kind {
            EntityKind::Item(item) => item.stack().item().name() == "minecraft:lead",
            _ => false,
        })
        .count()
}

/// A leashed boat runs the same `Leashable.tickLeash` path as a mob: a saved holder resolves on
/// its first tick (the leash data is the vehicle's), the elastic pull moves the boat, and a
/// holder beyond the snap distance breaks the leash with a lead drop.
#[test]
fn m11d_seam_vehicle_runs_the_leash_tick() {
    use crate::entity::leash::LeashData;

    let (mut world, id) = boat_world();
    let holder = world.add_mob("minecraft:chicken", Vec3::new(10.5, -60.0, 0.5));
    let uuid = world.context_ref().entities.get(holder).unwrap().base.uuid;
    let saved = Tag::Compound(Compound::new().with("UUID", crate::entity::item::uuid_tag(uuid)));
    // As after a reload: the leash comes back from its saved tag, unresolved.
    set_vehicle_leash(&mut world, id, Some(LeashData::from_tag(&saved)));
    assert!(
        !vehicle_leash(&world, id).unwrap().is_resolved(),
        "a loaded leash starts unresolved"
    );

    world.step(1);
    assert!(
        vehicle_leash(&world, id).unwrap().is_resolved(),
        "the vehicle tick resolves its leash holder"
    );
    let motion = world.context_ref().entities.get(id).unwrap().base.motion;
    assert!(
        motion.x > 0.0,
        "the elastic pull towards the holder: {motion:?}"
    );

    // Beyond the snap distance the lead breaks (and drops under the entity-drops rule).
    world.context().entities.get_mut(holder).unwrap().base.pos = Vec3::new(40.5, -60.0, 0.5);
    world.context().entities.moved(holder);
    world.step(1);
    assert!(
        vehicle_leash(&world, id).is_none(),
        "the snapped leash is gone"
    );
    assert_eq!(dropped_leads(&world), 1, "the lead is dropped");
}

/// A container vehicle holding a stack Plank cannot decode takes no hit, so its contents
/// are not scattered without that stack.
#[test]
fn a_vehicle_with_an_undecodable_stack_cannot_be_broken() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for name in ["minecraft:chest_minecart", "minecraft:oak_chest_boat"] {
        let broken = |id: &str| {
            let item = Compound::new()
                .with("id", id)
                .with("count", 1)
                .with("Slot", 0i8);
            let mut world = MemoryWorld::new();
            let cart = stored(name).with("Items", Tag::List(vec![Tag::Compound(item)]));
            let entity = spawn(&mut world, &cart);
            let source = DamageSource::of("minecraft:player_attack");
            tick::hurt(&mut world, entity, &source, 100.0, false);
            tick::hurt(&mut world, entity, &source, 1.0, true);
            tick::destroy(&mut world, entity);
            world
                .context_ref()
                .entities
                .get(entity)
                .is_some_and(|e| e.base.is_alive())
        };
        assert!(!broken("minecraft:stone"), "{name}");
        assert!(broken("mymod:thing"), "{name}");
    }
}
