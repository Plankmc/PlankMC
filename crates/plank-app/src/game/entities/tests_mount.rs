//! The application side of M11b's mount seam (design D11): `set_passengers` at pairing and
//! when the riders change, the passenger's rotation-only updates, and a jockey's chunk save
//! and reload.

use std::time::Instant;

use plank_game::entity::mount;
use plank_game::entity::nbt::{self, Decoded};
use plank_game::world::BlockWorld as _;
use plank_game::world::flags::UpdateFlags;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::SetPassengers;
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::ServerState;
use super::super::tests::Recorder;
use super::tests::{decode, packets, ready};

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn set_passengers(recorder: &Recorder) -> Vec<SetPassengers> {
    packets(recorder)
        .iter()
        .filter(|(kind, _)| *kind == cb::SET_PASSENGERS)
        .map(|(_, body)| decode(body))
        .collect()
}

/// A chicken and a zombie near the player, the zombie riding the chicken. The zombie
/// is summoned explicitly adult (`IsBaby` false): a finalized baby zombie mounts a
/// nearby chicken by itself (a 1-in-400 roll), which would race the mount below.
fn jockey(state: &mut ServerState) -> (i32, i32) {
    let at = state.players[&1].pos();
    let spot = Vec3::new(at.x + 3.0, at.y, at.z);
    let chicken = state
        .summon_entity("minecraft:chicken", spot, None)
        .unwrap();
    let adult = plank_nbt::Compound::new().with("IsBaby", false);
    let zombie = state
        .summon_entity("minecraft:zombie", spot, Some(&adult))
        .unwrap();
    assert!(mount::mount(&mut state.level_blocks(), zombie, chicken));
    (chicken, zombie)
}

#[test]
fn a_new_rider_sends_set_passengers_then_rides_without_moves() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let (chicken, zombie) = jockey(&mut state);
    clear(&recorder);
    state.tick(Instant::now());
    let sent = set_passengers(&recorder);
    assert!(
        sent.iter()
            .any(|p| p.vehicle.0 == chicken && p.passengers.iter().map(|v| v.0).eq([zombie])),
        "{sent:?}"
    );
    // The rider's updates carry no position of their own.
    for _ in 0..4 {
        clear(&recorder);
        state.tick(Instant::now());
        let moves: Vec<i32> = packets(&recorder)
            .iter()
            .filter(|(kind, body)| {
                [
                    cb::MOVE_ENTITY_POS,
                    cb::MOVE_ENTITY_POS_ROT,
                    cb::ENTITY_POSITION_SYNC,
                ]
                .contains(kind)
                    && !body.is_empty()
                    && decode_entity_id(body) == zombie
            })
            .map(|(kind, _)| *kind)
            .collect();
        assert!(moves.is_empty(), "{moves:?}");
    }
}

/// The leading `VarInt` entity id of an entity packet body.
fn decode_entity_id(body: &[u8]) -> i32 {
    let mut value = 0i32;
    for (shift, byte) in body.iter().take(5).enumerate() {
        value |= i32::from(byte & 0x7F) << (7 * shift);
        if byte & 0x80 == 0 {
            break;
        }
    }
    value
}

#[test]
fn a_paired_jockey_pairs_its_passengers() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let (chicken, zombie) = jockey(&mut state);
    state.tick(Instant::now());
    // A second viewer would get the bundle; unpair and pair again through the tracker.
    state.tracking.remove_entity(chicken, &mut state.players);
    state.tracking.remove_entity(zombie, &mut state.players);
    state.entities.store_tracked.swap_remove(&chicken);
    state.entities.store_tracked.swap_remove(&zombie);
    clear(&recorder);
    state.tick(Instant::now());
    let sent = set_passengers(&recorder);
    assert!(
        sent.iter().filter(|p| p.vehicle.0 == chicken).all(|p| p
            .passengers
            .iter()
            .map(|v| v.0)
            .eq([zombie])),
        "{sent:?}"
    );
    assert!(sent.len() >= 2, "{sent:?}");
}

#[test]
fn dismount_sends_one_empty_set_passengers() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let (chicken, zombie) = jockey(&mut state);
    state.tick(Instant::now());
    clear(&recorder);
    assert!(mount::dismount(&mut state.level_blocks(), zombie));
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    let sent = set_passengers(&recorder);
    let for_chicken: Vec<_> = sent.iter().filter(|p| p.vehicle.0 == chicken).collect();
    assert_eq!(for_chicken.len(), 1, "{sent:?}");
    assert!(for_chicken[0].passengers.is_empty(), "{sent:?}");
}

#[test]
fn a_cow_dismounting_a_boat_sends_one_empty_set_passengers() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let boat = state
        .summon_entity(
            "minecraft:oak_boat",
            Vec3::new(at.x + 4.0, at.y, at.z + 4.0),
            None,
        )
        .unwrap();
    let cow = state.summon_entity("minecraft:cow", at, None).unwrap();
    assert!(mount::mount(&mut state.level_blocks(), cow, boat));
    state.tick(Instant::now());
    clear(&recorder);
    // The command path: dismount on the level blocks, then refresh records.
    assert!(mount::dismount(&mut state.level_blocks(), cow));
    state.refresh_store_records();
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    let sent = set_passengers(&recorder);
    let for_boat: Vec<_> = sent.iter().filter(|p| p.vehicle.0 == boat).collect();
    assert_eq!(for_boat.len(), 1, "{sent:?}");
    assert!(for_boat[0].passengers.is_empty(), "{sent:?}");
    // The cow does not climb straight back onto the boat: after leaving it
    // its boarding cooldown (60 ticks) blocks the boat's automatic mount,
    // even when it falls back onto the deck on flat ground (where the
    // beside-the-boat dismount spot has no valid floor and vanilla falls
    // back to on top too).
    let cow_record = state
        .block_changes
        .context
        .entities
        .get(cow)
        .expect("the cow");
    assert_eq!(cow_record.base.vehicle, None);
    assert!(cow_record.base.boarding_cooldown > 0);
}

/// `AbstractBoat.getDismountLocationForPassenger` beside the boat: only
/// water below the spot blocks the beside spots (`isWaterAt`); lava below
/// still yields the slab spot beside the boat.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's floor to int for block positions"
)]
fn a_cow_dismounts_beside_a_boat_even_with_lava_below_the_spot() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let boat = state.summon_entity("minecraft:oak_boat", at, None).unwrap();
    let cow = state.summon_entity("minecraft:cow", at, None).unwrap();
    assert!(mount::mount(&mut state.level_blocks(), cow, boat));

    let boat_pos = state
        .block_changes
        .context
        .entities
        .get(boat)
        .unwrap()
        .base
        .pos;
    let boat_top = state
        .block_changes
        .context
        .entities
        .get(boat)
        .unwrap()
        .base
        .bounding_box()[4];
    let block = |pos: plank_types::Vec3| {
        BlockPos::new(
            pos.x.floor() as i32,
            pos.y.floor() as i32,
            pos.z.floor() as i32,
        )
    };
    // The escape spot for a yaw-0 passenger is one block +z of the boat:
    // a slab there (its floor is a valid dismount spot), lava under it.
    let spot = BlockPos::new(
        block(boat_pos).x,
        boat_top.floor() as i32,
        block(boat_pos).z + 1,
    );
    let slab = plank_data::blocks::default_state("minecraft:stone_slab").unwrap();
    let lava = plank_data::blocks::default_state("minecraft:lava").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(spot, slab, UpdateFlags::CLIENTS)
    );
    assert!(state.level_blocks().set_block_default(
        BlockPos::new(spot.x, spot.y - 1, spot.z),
        lava,
        UpdateFlags::CLIENTS,
    ));

    assert!(mount::dismount(&mut state.level_blocks(), cow));
    let cow_pos = state
        .block_changes
        .context
        .entities
        .get(cow)
        .unwrap()
        .base
        .pos;
    assert!(
        cow_pos.z > boat_pos.z + 1.0 && (cow_pos.y - (f64::from(spot.y) + 0.5)).abs() < 1e-9,
        "beside the boat on the slab: cow at {cow_pos:?}, spot {spot:?}"
    );
}

#[test]
fn a_player_rider_sends_set_passengers() {
    // M11d SK-R: a player in the passenger list is diffed like a mob, so the vehicle's
    // tracker sends `set_passengers` with the player id.
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let chicken = state.summon_entity("minecraft:chicken", at, None).unwrap();
    let player_id = state.players[&1].entity_id();
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            chicken
        ));
    }
    clear(&recorder);
    state.tick(Instant::now());
    let sent = set_passengers(&recorder);
    assert!(
        sent.iter()
            .any(|p| p.vehicle.0 == chicken && p.passengers.iter().map(|v| v.0).eq([player_id])),
        "{sent:?}"
    );
}

/// `ServerPlayer.startRiding` and `removeVehicle`: the rider's own client gets the
/// vehicle's passenger list at once, before the tracker's pass.
#[test]
fn a_player_rider_gets_the_direct_set_passengers() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let chicken = state.summon_entity("minecraft:chicken", at, None).unwrap();
    let player_id = state.players[&1].entity_id();
    clear(&recorder);
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            chicken
        ));
    }
    let sent = set_passengers(&recorder);
    assert_eq!(sent.len(), 1, "one direct packet: {sent:?}");
    assert!(
        sent.iter()
            .any(|p| p.vehicle.0 == chicken && p.passengers.iter().map(|v| v.0).eq([player_id])),
        "startRiding: {sent:?}"
    );
    clear(&recorder);
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(mount::dismount_player(&mut world, &mut players, player_id));
    }
    let sent = set_passengers(&recorder);
    assert_eq!(sent.len(), 1, "one direct packet: {sent:?}");
    assert!(
        sent.iter()
            .any(|p| p.vehicle.0 == chicken && p.passengers.is_empty()),
        "removeVehicle: {sent:?}"
    );
}

/// `AbstractBoat.getDismountLocationForPassenger` on flat ground: a full block under the
/// beside spot is a valid floor (`getBlockFloorHeight`: an empty block above a full one is
/// floor 0), so the rider steps off beside the boat, not onto its top.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's floor to int for block positions"
)]
fn a_cow_dismounts_beside_a_boat_on_flat_ground() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let boat = state.summon_entity("minecraft:oak_boat", at, None).unwrap();
    let cow = state.summon_entity("minecraft:cow", at, None).unwrap();
    assert!(mount::mount(&mut state.level_blocks(), cow, boat));
    let (boat_pos, boat_top) = {
        let entity = state
            .block_changes
            .context
            .entities
            .get(boat)
            .expect("the boat");
        (entity.base.pos, entity.base.bounding_box()[4])
    };
    let spot = BlockPos::new(
        boat_pos.x.floor() as i32,
        boat_top.floor() as i32,
        boat_pos.z.floor() as i32 + 1,
    );
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    assert!(state.level_blocks().set_block_default(
        BlockPos::new(spot.x, spot.y - 1, spot.z),
        stone,
        UpdateFlags::CLIENTS,
    ));
    assert!(mount::dismount(&mut state.level_blocks(), cow));
    let cow_pos = state
        .block_changes
        .context
        .entities
        .get(cow)
        .unwrap()
        .base
        .pos;
    assert!(
        (cow_pos.y - f64::from(spot.y)).abs() < 1e-9,
        "on the ground beside the boat: cow at {cow_pos:?}, spot {spot:?}"
    );
}

/// A sneaking interact packet writes the shared shift flag (`handleInteract`'s
/// `setShiftKeyDown`), and the riding player's next tick reads it as the
/// dismount key: the rider climbs off without any `player_input` packet.
#[test]
fn a_sneaking_interact_dismounts_the_rider() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let chicken = state.summon_entity("minecraft:chicken", at, None).unwrap();
    let player_id = state.players[&1].entity_id();
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            chicken
        ));
    }
    state.handle(
        crate::game::Inbound::Packet {
            connection: 1,
            packet: plank_protocol::packets::play::Serverbound::Interact(
                plank_protocol::packets::play::Interact {
                    entity_id: plank_protocol::types::VarInt(chicken),
                    hand: plank_protocol::packets::play::InteractionHand::MainHand,
                    location: plank_protocol::types::LpVec3(Vec3::ZERO),
                    using_secondary_action: true,
                },
            ),
        },
        Instant::now(),
    );
    state.tick(Instant::now());
    assert_eq!(
        state.players[&1].vehicle(),
        None,
        "the sneaking interact dismounted the rider"
    );
    // Paper clears the shift flag after that dismount (`Player.rideTick`), so the player
    // stands again although no `player_input` packet said so.
    assert!(!state.tracking.is_holding_shift(1));
    state.tick(Instant::now());
    assert_eq!(
        state.players[&1].eye_height().to_bits(),
        f64::from(1.62_f32).to_bits()
    );
}

/// After the dismount the client still holds shift: its next input, the same shift with
/// another key, leaves the player standing (Paper sets the flag only when the shift bit
/// changes); releasing and pressing again sneaks. The last input keeps the shift key.
#[test]
fn a_held_shift_key_sneaks_again_only_after_a_release() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let chicken = state.summon_entity("minecraft:chicken", at, None).unwrap();
    let player_id = state.players[&1].entity_id();
    let input = |state: &mut ServerState, flags: u8| {
        state.handle(
            crate::game::Inbound::Packet {
                connection: 1,
                packet: plank_protocol::packets::play::Serverbound::PlayerInput(
                    plank_protocol::packets::play::PlayerInput { flags },
                ),
            },
            Instant::now(),
        );
        state.tick(Instant::now());
    };
    state.handle_packet(
        1,
        plank_protocol::packets::play::Serverbound::PlayerLoaded(
            plank_protocol::packets::play::PlayerLoaded,
        ),
    );
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            chicken
        ));
    }
    let shift = plank_protocol::packets::play::input_flags::SHIFT;
    let forward = plank_protocol::packets::play::input_flags::FORWARD;
    input(&mut state, shift);
    assert_eq!(state.players[&1].vehicle(), None);
    assert!(!state.tracking.is_holding_shift(1));
    assert!(state.players[&1].ride_input().sneak);
    input(&mut state, shift | forward);
    assert!(!state.tracking.is_holding_shift(1));
    input(&mut state, forward);
    input(&mut state, shift | forward);
    assert!(state.tracking.is_holding_shift(1));
}

#[test]
fn a_jockey_saves_in_its_vehicle_and_reloads_linked() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let (chicken, zombie) = jockey(&mut state);
    state.tick(Instant::now());
    let pos = state
        .block_changes
        .context
        .entities
        .get(chicken)
        .unwrap()
        .base
        .block_pos()
        .chunk();
    let saved = {
        let items = &mut state.world.chunks.items;
        let store = Some(&state.block_changes.context.entities);
        assert!(items.stale, "exercise the stale map path");
        let scoped =
            items.encode_autosave_chunk(pos, store, &mut super::AutosaveEntityIds::default());
        assert!(items.stale, "scoped encoding must not rebuild the full map");
        assert_eq!(scoped, items.encode_chunk(pos, store));
        scoped
    };
    let vehicles: Vec<_> = saved
        .iter()
        .filter(|c| c.string("id") == Some("minecraft:chicken"))
        .collect();
    assert_eq!(vehicles.len(), 1);
    assert!(
        !saved
            .iter()
            .any(|c| c.string("id") == Some("minecraft:zombie")),
        "the rider is saved inside its vehicle"
    );
    let riders = vehicles[0].list("Passengers").unwrap();
    assert_eq!(
        riders[0].as_compound().unwrap().string("id"),
        Some("minecraft:zombie")
    );
    // Reload: the old pair leaves, the saved vehicle arrives with its chunk.
    let compound = vehicles[0].clone();
    for id in [zombie, chicken] {
        plank_game::entity::mob::remove_mob(
            &mut state.level_blocks(),
            id,
            plank_game::entity::RemovalReason::Discarded,
        );
    }
    let Decoded::Record(record) = nbt::decode(&compound) else {
        panic!("a chicken decodes");
    };
    state.world.chunks.items.adopt_records(vec![*record]);
    state.tick(Instant::now());
    let store = &state.block_changes.context.entities;
    let vehicle = store
        .iter()
        .find(|e| {
            e.base.type_id
                == i32::from(plank_data::entities::entity_type_id("minecraft:chicken").unwrap())
        })
        .unwrap();
    let rider = store.get(vehicle.base.passenger_ids[0]).unwrap();
    assert_eq!(rider.base.vehicle, Some(vehicle.base.id));
    assert!(vehicle.base.passengers.is_empty());
    let _ = ChunkPos::new(0, 0);
}

/// A stored compound for an imported record at `pos` (`uuid` written as the four-int tag).
fn stored_entity(id: &str, uuid: u128, pos: Vec3) -> plank_nbt::Compound {
    plank_nbt::Compound::new()
        .with("id", id)
        .with(
            "Pos",
            plank_nbt::Tag::List(vec![
                plank_nbt::Tag::Double(pos.x),
                plank_nbt::Tag::Double(pos.y),
                plank_nbt::Tag::Double(pos.z),
            ]),
        )
        .with("UUID", plank_game::entity::item::uuid_tag(uuid))
}

/// Adopts `compound` as a chunk record arrival and ticks once, so the import joins the level.
fn import(state: &mut ServerState, compound: &plank_nbt::Compound) {
    let Decoded::Record(record) = nbt::decode(compound) else {
        panic!("the imported compound decodes");
    };
    state.world.chunks.items.adopt_records(vec![*record]);
    state.tick(Instant::now());
}

fn ids_of_type(state: &ServerState, name: &str) -> Vec<(i32, u128)> {
    let type_id = i32::from(plank_data::entities::entity_type_id(name).unwrap());
    state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|e| e.base.type_id == type_id)
        .map(|e| (e.base.id, e.base.uuid))
        .collect()
}

/// An imported record whose UUID a live record already has: a nearby same-type duplicate is
/// discarded, while a far one and a different-type one are admitted with a fresh UUID. The
/// live record keeps its UUID either way, so UUID references stay unambiguous.
#[test]
fn an_imported_duplicate_uuid_is_discarded_near_and_regenerated_far() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let spot = Vec3::new(at.x + 3.0, at.y, at.z);
    let live = state
        .summon_entity("minecraft:chicken", spot, None)
        .unwrap();
    let live_uuid = state
        .block_changes
        .context
        .entities
        .get(live)
        .unwrap()
        .base
        .uuid;
    assert_ne!(live_uuid, 0);

    // Nearby, same type: discarded, the live chicken stays the only one with that UUID.
    import(
        &mut state,
        &stored_entity(
            "minecraft:chicken",
            live_uuid,
            Vec3::new(spot.x + 1.0, spot.y, spot.z),
        ),
    );
    let chickens = ids_of_type(&state, "minecraft:chicken");
    assert_eq!(chickens, [(live, live_uuid)], "the duplicate was discarded");

    // Far away: admitted with a fresh UUID.
    import(
        &mut state,
        &stored_entity(
            "minecraft:chicken",
            live_uuid,
            Vec3::new(spot.x + 100.0, spot.y, spot.z),
        ),
    );
    let chickens = ids_of_type(&state, "minecraft:chicken");
    assert_eq!(chickens.len(), 2, "both chickens live");
    let far = chickens.iter().find(|(id, _)| *id != live).unwrap();
    assert_ne!(far.1, live_uuid, "the far import was regenerated");
    assert_ne!(far.1, 0);
    assert_eq!(
        state.block_changes.context.entities.id_of_uuid(live_uuid),
        Some(live)
    );
    assert_eq!(
        state.block_changes.context.entities.id_of_uuid(far.1),
        Some(far.0)
    );

    // Nearby but a different type: admitted with a fresh UUID.
    import(
        &mut state,
        &stored_entity(
            "minecraft:pig",
            live_uuid,
            Vec3::new(spot.x + 1.0, spot.y, spot.z),
        ),
    );
    let pigs = ids_of_type(&state, "minecraft:pig");
    assert_eq!(pigs.len(), 1, "the pig was admitted");
    assert_ne!(pigs[0].1, live_uuid, "the pig was regenerated");
}

/// An imported passenger whose UUID a live record already has (nearby, same type) is
/// discarded without losing its vehicle, and imported records without a UUID each receive
/// a fresh one instead of sharing the empty identity.
#[test]
fn an_imported_passenger_duplicate_is_discarded_and_a_missing_uuid_is_assigned() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let spot = Vec3::new(at.x + 3.0, at.y, at.z);
    // With NBT, even empty, the zombie rolls nothing: no chicken of its own to ride.
    let zombie = state
        .summon_entity("minecraft:zombie", spot, Some(&plank_nbt::Compound::new()))
        .unwrap();
    let zombie_uuid = state
        .block_changes
        .context
        .entities
        .get(zombie)
        .unwrap()
        .base
        .uuid;

    let rider = stored_entity("minecraft:zombie", zombie_uuid, spot);
    let vehicle = stored_entity("minecraft:chicken", 0x1234_5678_9abc_def0, spot).with(
        "Passengers",
        plank_nbt::Tag::List(vec![plank_nbt::Tag::Compound(rider)]),
    );
    import(&mut state, &vehicle);
    let chickens = ids_of_type(&state, "minecraft:chicken");
    assert_eq!(chickens.len(), 1, "the vehicle was admitted");
    let vehicle_record = state
        .block_changes
        .context
        .entities
        .get(chickens[0].0)
        .unwrap();
    assert!(
        vehicle_record.base.passenger_ids.is_empty(),
        "the duplicate rider was discarded"
    );
    assert_eq!(
        ids_of_type(&state, "minecraft:zombie"),
        [(zombie, zombie_uuid)]
    );

    // Two imports with no UUID at all: both admitted, each with its own fresh UUID. (Boats:
    // a mob's constructor already draws a UUID when its compound has none.)
    for dx in [5.0, 6.0] {
        let bare = plank_nbt::Compound::new()
            .with("id", "minecraft:oak_boat")
            .with(
                "Pos",
                plank_nbt::Tag::List(vec![
                    plank_nbt::Tag::Double(spot.x + dx),
                    plank_nbt::Tag::Double(spot.y),
                    plank_nbt::Tag::Double(spot.z),
                ]),
            );
        import(&mut state, &bare);
    }
    let boats = ids_of_type(&state, "minecraft:oak_boat");
    assert_eq!(boats.len(), 2, "both bare imports were admitted");
    assert!(boats.iter().all(|(_, uuid)| *uuid != 0), "{boats:?}");
    assert_ne!(boats[0].1, boats[1].1, "each import has its own UUID");
}

#[test]
fn a_summoned_minecart_carries_its_passenger_from_the_start() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let spot = Vec3::new(at.x + 3.0, at.y, at.z);
    let passengers = plank_nbt::Compound::new().with(
        "Passengers",
        plank_nbt::Tag::List(vec![plank_nbt::Tag::Compound(
            plank_nbt::Compound::new().with("id", plank_nbt::Tag::String("minecraft:pig".into())),
        )]),
    );
    let cart = state
        .summon_entity("minecraft:minecart", spot, Some(&passengers))
        .unwrap();
    let store = &state.block_changes.context.entities;
    let riders = store.get(cart).unwrap().base.passenger_ids.clone();
    assert_eq!(riders.len(), 1, "the pig rides the cart");
    let pig = store.get(riders[0]).unwrap();
    assert_eq!(pig.base.vehicle, Some(cart));
}

/// The bundles (between delimiter pairs) among the packets recorded after `mark` packets.
fn bundles_since(recorder: &Recorder, mark: usize) -> Vec<Vec<(i32, Vec<u8>)>> {
    let mut bundles = Vec::new();
    let mut current: Option<Vec<(i32, Vec<u8>)>> = None;
    for packet in packets(recorder).into_iter().skip(mark) {
        if packet.0 == cb::BUNDLE_DELIMITER {
            match current.take() {
                Some(bundle) => bundles.push(bundle),
                None => current = Some(Vec::new()),
            }
        } else if let Some(bundle) = &mut current {
            bundle.push(packet);
        }
    }
    bundles
}

/// Whether `bundle` pairs `add_id` and names `passengers` on `vehicle` with `set_passengers`.
fn bundle_has_passengers(
    bundle: &[(i32, Vec<u8>)],
    add_id: i32,
    vehicle: i32,
    passengers: &[i32],
) -> bool {
    use plank_protocol::packets::play::AddEntity;
    let has_add = bundle.iter().any(|(id, body)| {
        *id == cb::ADD_ENTITY
            && plank_protocol::decode_exact::<AddEntity>(body)
                .is_ok_and(|a| a.entity_id.0 == add_id)
    });
    let has_link = bundle.iter().any(|(id, body)| {
        *id == cb::SET_PASSENGERS && {
            let sp: SetPassengers = plank_protocol::decode_exact(body).unwrap();
            sp.vehicle.0 == vehicle
                && sp
                    .passengers
                    .iter()
                    .map(|v| v.0)
                    .eq(passengers.iter().copied())
        }
    });
    has_add && has_link
}

#[test]
fn a_late_viewer_gets_the_boats_passengers_in_the_pairing_bundle() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let boat = state
        .summon_entity(
            "minecraft:oak_boat",
            Vec3::new(at.x + 4.0, at.y, at.z + 4.0),
            None,
        )
        .unwrap();
    let cow = state.summon_entity("minecraft:cow", at, None).unwrap();
    assert!(mount::mount(&mut state.level_blocks(), cow, boat));
    state.tick(Instant::now());
    // A viewer that starts tracking the boat now (the tracker is dropped and re-paired):
    // the pairing bundle itself must name the rider already aboard, not only the next
    // change pass's diff.
    state.tracking.remove_entity(boat, &mut state.players);
    state.entities.store_tracked.swap_remove(&boat);
    clear(&recorder);
    let mark = packets(&recorder).len();
    state.tick(Instant::now());
    let bundles = bundles_since(&recorder, mark);
    assert!(
        bundles
            .iter()
            .any(|b| bundle_has_passengers(b, boat, boat, &[cow])),
        "the boat's pairing bundle names its rider: {bundles:?}"
    );
}

// =============================================================================================
// A rider whose vehicle leaves the level (`Entity.setRemoved` ejects every passenger):
// the player link must release and the next move must land.
// =============================================================================================

/// Mounts player 1 on `vehicle` through the port and settles one tick.
fn rider_on(state: &mut ServerState, vehicle: i32) -> i32 {
    let player_id = state.players[&1].entity_id();
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            vehicle
        ));
    }
    state.tick(Instant::now());
    assert_eq!(
        state.players[&1].vehicle(),
        Some(vehicle),
        "the player rides"
    );
    player_id
}

/// A lethal player-attack hit on the stored mob `id` from player `attacker`.
fn lethal_hit(state: &mut ServerState, id: i32, attacker: i32) {
    let mut source = plank_game::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(plank_game::entity::EntityRef::Player(attacker));
    source.direct = Some(plank_game::entity::EntityRef::Player(attacker));
    plank_game::entity::mob::living::hurt_stored(&mut state.level_blocks(), id, &source, 100.0);
}

/// Confirms the latest teleport the dismount sent, so the next move counts.
pub(super) fn confirm_teleports(state: &mut ServerState, recorder: &Recorder) {
    use plank_protocol::packets::play::PlayerPosition;

    let latest = packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == cb::PLAYER_POSITION)
        .filter_map(|(_, body)| plank_protocol::decode_exact::<PlayerPosition>(&body).ok())
        .max_by_key(|packet| packet.teleport_id.0);
    if let Some(packet) = latest {
        state.handle(
            crate::game::Inbound::Packet {
                connection: 1,
                packet: plank_protocol::packets::play::Serverbound::AcceptTeleportation(
                    plank_protocol::packets::play::AcceptTeleportation {
                        teleport_id: packet.teleport_id,
                        x: packet.x,
                        y: packet.y,
                        z: packet.z,
                        yaw: packet.yaw,
                        pitch: packet.pitch,
                    },
                ),
            },
            Instant::now(),
        );
        state.tick(Instant::now());
    }
}

/// [`assert_released_and_moves`] with a step-down-and-back move (the rider was left
/// standing on the cart beside the redstone block, so the plain +1 step is inside it).
fn assert_released_and_moves_down(state: &mut ServerState, recorder: &Recorder) {
    assert_released_and_moves_inner(state, recorder, -1.0, -1.0, -1.0);
}

/// Asserts the link released and a following move packet changes the server position.
fn assert_released_and_moves(state: &mut ServerState, recorder: &Recorder) {
    assert_released_and_moves_inner(state, recorder, 1.0, 0.0, 1.0);
}

fn assert_released_and_moves_inner(
    state: &mut ServerState,
    recorder: &Recorder,
    dx: f64,
    dy: f64,
    want_sign: f64,
) {
    // A dying mob leaves the store only after its death time, so tick until the
    // release (bounded well past twenty ticks).
    for _ in 0..40 {
        if state.players[&1].vehicle().is_none() {
            break;
        }
        state.tick(Instant::now());
    }
    assert_eq!(
        state.players[&1].vehicle(),
        None,
        "the vehicle link released"
    );
    confirm_teleports(state, recorder);

    let before = state.players[&1].pos();
    state.handle(
        crate::game::Inbound::Packet {
            connection: 1,
            packet: plank_protocol::packets::play::Serverbound::MovePlayerPos(
                plank_protocol::packets::play::MovePlayerPos {
                    x: before.x + dx,
                    y: before.y + dy,
                    z: before.z,
                    flags: plank_protocol::packets::play::move_flags::ON_GROUND,
                },
            ),
        },
        Instant::now(),
    );
    state.tick(Instant::now());
    state.tick(Instant::now());
    let after = state.players[&1].pos();
    assert!(
        (after.x - before.x) * want_sign > 0.5,
        "the next move landed: {before:?} -> {after:?}"
    );
}

#[test]
fn a_player_whose_horse_dies_is_dismounted_and_can_move() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let horse = state.summon_entity("minecraft:horse", at, None).unwrap();
    let player_id = rider_on(&mut state, horse);
    lethal_hit(&mut state, horse, player_id);
    assert_released_and_moves(&mut state, &recorder);
}

#[test]
fn a_player_whose_minecart_another_player_destroys_is_dismounted_and_can_move() {
    let (mut state, storage, channel, recorder) = ready(|_| {});
    let _bravo = super::projectile_view::tests::second_player(&mut state, &storage, &channel);
    let bravo_id = state
        .players
        .values()
        .map(super::super::player::Player::entity_id)
        .find(|id| *id != state.players[&1].entity_id())
        .expect("the second player");
    let at = state.players[&1].pos();
    let cart = state.summon_entity("minecraft:minecart", at, None).unwrap();
    rider_on(&mut state, cart);
    let mut source = plank_game::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(plank_game::entity::EntityRef::Player(bravo_id));
    source.direct = Some(plank_game::entity::EntityRef::Player(bravo_id));
    assert!(plank_game::entity::vehicle::tick::hurt(
        &mut state.level_blocks(),
        cart,
        &source,
        5.0,
        false,
    ));
    assert_released_and_moves(&mut state, &recorder);
}

#[test]
fn a_player_whose_boat_another_player_destroys_is_dismounted_and_can_move() {
    let (mut state, storage, channel, recorder) = ready(|_| {});
    let _bravo = super::projectile_view::tests::second_player(&mut state, &storage, &channel);
    let bravo_id = state
        .players
        .values()
        .map(super::super::player::Player::entity_id)
        .find(|id| *id != state.players[&1].entity_id())
        .expect("the second player");
    let at = state.players[&1].pos();
    let boat = state.summon_entity("minecraft:oak_boat", at, None).unwrap();
    rider_on(&mut state, boat);
    let mut source = plank_game::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(plank_game::entity::EntityRef::Player(bravo_id));
    source.direct = Some(plank_game::entity::EntityRef::Player(bravo_id));
    assert!(plank_game::entity::vehicle::tick::hurt(
        &mut state.level_blocks(),
        boat,
        &source,
        5.0,
        false,
    ));
    assert_released_and_moves(&mut state, &recorder);
}

#[test]
fn a_player_whose_pig_is_killed_by_command_is_dismounted_and_can_move() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let tagged = plank_nbt::Compound::new().with(
        "Tags",
        plank_nbt::Tag::List(vec![plank_nbt::Tag::String("ridden-pig".to_owned())]),
    );
    let pig = state
        .summon_entity("minecraft:pig", at, Some(&tagged))
        .unwrap();
    rider_on(&mut state, pig);
    // `/kill` from the console (the joined test player is no operator).
    let (reply, _answer) = flume::bounded(1);
    state.handle(
        crate::game::Inbound::Rcon {
            id: 1,
            command: "kill @e[type=minecraft:pig]".to_owned(),
            reply,
        },
        Instant::now(),
    );
    assert_released_and_moves(&mut state, &recorder);
}

#[test]
fn a_player_on_a_splitting_slime_is_dismounted_and_can_move() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let big = plank_nbt::Compound::new().with("Size", 3);
    let slime = state
        .summon_entity("minecraft:slime", at, Some(&big))
        .unwrap();
    let player_id = rider_on(&mut state, slime);
    lethal_hit(&mut state, slime, player_id);
    assert_released_and_moves(&mut state, &recorder);
    let children = state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|entity| {
            plank_game::entity::types::type_name(entity.base.type_id) == Some("minecraft:slime")
        })
        .count();
    assert!(children >= 2, "the slime split: {children} children left");
}

/// A powered activator rail three blocks east of the player, and a minecart one block
/// above it with player 1 aboard. No tick ran since the mount: the first cart tick on
/// the powered rail already ejects.
#[allow(
    clippy::cast_possible_truncation,
    reason = "fixture coordinates near spawn"
)]
fn rider_over_activator_rail(state: &mut ServerState) -> i32 {
    let at = state.players[&1].pos();
    let spot = Vec3::new(at.x + 3.0, at.y, at.z);
    let rail_pos = BlockPos::new(
        spot.x.floor() as i32,
        spot.y.floor() as i32,
        spot.z.floor() as i32,
    );
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let below = BlockPos::new(rail_pos.x, rail_pos.y - 1, rail_pos.z);
    assert!(
        state
            .level_blocks()
            .set_block_default(below, stone, UpdateFlags::CLIENTS)
    );
    let powered = plank_data::blocks::block("minecraft:activator_rail")
        .unwrap()
        .state_with(&[("powered", "true")])
        .unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(rail_pos, powered, UpdateFlags::CLIENTS)
    );
    // Placement conformance clears `powered`; a redstone block beside the rail
    // powers it again.
    let redstone = plank_data::blocks::default_state("minecraft:redstone_block").unwrap();
    assert!(state.level_blocks().set_block_default(
        BlockPos::new(rail_pos.x + 1, rail_pos.y, rail_pos.z),
        redstone,
        UpdateFlags::ALL,
    ));
    assert_eq!(
        plank_data::blocks::property_of(state.level_blocks().state(rail_pos), "powered"),
        Some("true"),
        "the rail is powered"
    );
    let cart_at = Vec3::new(
        f64::from(rail_pos.x) + 0.5,
        f64::from(rail_pos.y) + 1.0,
        f64::from(rail_pos.z) + 0.5,
    );
    let cart = state
        .summon_entity("minecraft:minecart", cart_at, None)
        .unwrap();
    board(state, cart);
    cart
}

#[test]
fn a_player_in_a_minecart_on_a_powered_activator_rail_is_dismounted_and_can_move() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    rider_over_activator_rail(&mut state);
    assert_released_and_moves_down(&mut state, &recorder);
}

/// The eject of a live cart reaches its rider as the source sends it:
/// `ServerPlayer.removeVehicle`'s list, then the dismount's position, then the
/// tracker's own list on its next pass. The first list here is the tracker's for the
/// mount, which no tick had run for yet.
#[test]
fn an_activator_eject_sends_the_list_then_the_position() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let cart = rider_over_activator_rail(&mut state);
    clear(&recorder);
    state.tick(Instant::now());
    state.tick(Instant::now());
    assert_eq!(
        dismount_packets(&recorder, cart),
        [
            Sent::Passengers(vec![state.players[&1].entity_id()]),
            Sent::Passengers(vec![]),
            Sent::Position,
            Sent::Passengers(vec![])
        ]
    );
}

/// Paper: a cancelled ejection keeps the passenger in the cart's list; the rail asks
/// again on the next powered tick.
#[test]
fn a_cancelled_activator_eject_keeps_the_rider_and_asks_again() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    crate::game::tests::install_hooks(&mut state, std::sync::Arc::new(CancelDismounts));
    let cart = rider_over_activator_rail(&mut state);
    let player_id = state.players[&1].entity_id();
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    assert_eq!(state.players[&1].vehicle(), Some(cart), "rides on");
    let listed = state.block_changes.context.entities.get(cart).unwrap();
    assert_eq!(listed.base.passenger_ids, [player_id], "stays listed");
    crate::game::tests::install_hooks(&mut state, std::sync::Arc::new(plank_game::hooks::NoHooks));
    clear(&recorder);
    state.tick(Instant::now());
    assert_eq!(state.players[&1].vehicle(), None, "asked again and ejected");
}

/// Mounts player 1 on `vehicle` through the port, without a tick.
fn board(state: &mut ServerState, vehicle: i32) {
    let player_id = state.players[&1].entity_id();
    mount_as(state, player_id, vehicle);
    assert_eq!(
        state.players[&1].vehicle(),
        Some(vehicle),
        "the player rides"
    );
}

fn mount_as(state: &mut ServerState, player_id: i32, vehicle: i32) {
    let (mut world, mut players) = state.entity_phase_parts();
    assert!(mount::mount_player(
        &mut world,
        &mut players,
        player_id,
        vehicle
    ));
}

/// Hooks that cancel every dismount (Paper's cancellable exit events).
#[derive(Debug)]
struct CancelDismounts;

impl plank_game::hooks::GameHooks for CancelDismounts {
    fn vehicle_exit(
        &self,
        _scope: plank_game::hooks::Scope,
        _event: &plank_game::hooks::VehicleExit,
    ) -> plank_game::hooks::Decision {
        plank_game::hooks::Decision::Cancel
    }

    fn entity_dismount(
        &self,
        _scope: plank_game::hooks::Scope,
        _event: &plank_game::hooks::EntityDismount,
    ) -> plank_game::hooks::Decision {
        plank_game::hooks::Decision::Cancel
    }
}

/// Safety net: even when a hook cancels the removal eject's dismount, a link to a
/// vehicle that no longer exists is force-released instead of blocking moves.
#[test]
fn a_cancelled_eject_still_releases_the_link_to_the_gone_vehicle() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    crate::game::tests::install_hooks(&mut state, std::sync::Arc::new(CancelDismounts));
    let at = state.players[&1].pos();
    let horse = state.summon_entity("minecraft:horse", at, None).unwrap();
    let player_id = rider_on(&mut state, horse);
    lethal_hit(&mut state, horse, player_id);
    assert_released_and_moves(&mut state, &recorder);
}

/// The unload exception: a vehicle leaving for a chunk unload keeps its links for
/// the save (the relation is not released).
#[test]
fn a_player_whose_mount_unloads_keeps_the_link() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let horse = state.summon_entity("minecraft:horse", at, None).unwrap();
    rider_on(&mut state, horse);
    plank_game::entity::remove_entity(
        &mut state.level_blocks(),
        horse,
        plank_game::entity::RemovalReason::UnloadedToChunk,
    );
    state.tick(Instant::now());
    assert_eq!(
        state.players[&1].vehicle(),
        Some(horse),
        "an unloaded vehicle keeps its rider link"
    );
}

#[test]
fn a_player_whose_mount_peaceful_removes_is_dismounted_and_can_move() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let adult = plank_nbt::Compound::new().with("IsBaby", false);
    let zombie = state
        .summon_entity("minecraft:zombie", at, Some(&adult))
        .unwrap();
    rider_on(&mut state, zombie);
    assert!(state.set_difficulty(plank_types::Difficulty::Peaceful, true));
    assert_released_and_moves(&mut state, &recorder);
}

// =============================================================================================
// What the rider and a viewer are sent, and where the rider is put.
// =============================================================================================

/// The packets of a dismount that name `vehicle` (or move the receiver), in sending order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Sent {
    Passengers(Vec<i32>),
    Position,
    Removed,
    Effect(i32),
    EffectRemoved(i32),
}

fn dismount_packets(recorder: &Recorder, vehicle: i32) -> Vec<Sent> {
    use plank_protocol::packets::play::{RemoveEntities, RemoveMobEffect, UpdateMobEffect};

    packets(recorder)
        .iter()
        .filter_map(|(kind, body)| match *kind {
            cb::SET_PASSENGERS => {
                let p: SetPassengers = decode(body);
                (p.vehicle.0 == vehicle)
                    .then(|| Sent::Passengers(p.passengers.iter().map(|v| v.0).collect()))
            }
            cb::PLAYER_POSITION => Some(Sent::Position),
            cb::REMOVE_ENTITIES => {
                let p: RemoveEntities = decode(body);
                p.entity_ids
                    .iter()
                    .any(|id| id.0 == vehicle)
                    .then_some(Sent::Removed)
            }
            cb::UPDATE_MOB_EFFECT => {
                let p: UpdateMobEffect = decode(body);
                (p.entity_id.0 == vehicle).then_some(Sent::Effect(p.effect.0))
            }
            cb::REMOVE_MOB_EFFECT => {
                let p: RemoveMobEffect = decode(body);
                (p.entity_id.0 == vehicle).then_some(Sent::EffectRemoved(p.effect.0))
            }
            _ => None,
        })
        .collect()
}

fn destroy_vehicle(state: &mut ServerState, vehicle: i32, attacker: i32) {
    let mut source = plank_game::living::damage::DamageSource::of("minecraft:player_attack");
    source.causing = Some(plank_game::entity::EntityRef::Player(attacker));
    source.direct = Some(plank_game::entity::EntityRef::Player(attacker));
    assert!(plank_game::entity::vehicle::tick::hurt(
        &mut state.level_blocks(),
        vehicle,
        &source,
        100.0,
        false,
    ));
}

/// Alex (the rider) and Bravo, a viewer beside him.
fn two_players() -> (ServerState, Recorder, Recorder, i32, i32) {
    let (mut state, storage, channel, alex) = ready(|_| {});
    let bravo = super::projectile_view::tests::second_player(&mut state, &storage, &channel);
    let alex_id = state.players[&1].entity_id();
    let bravo_id = state.players[&2].entity_id();
    (state, alex, bravo, alex_id, bravo_id)
}

#[test]
fn a_destroyed_cart_sends_its_rider_the_list_the_position_then_the_removal() {
    let (mut state, alex, bravo, _alex_id, bravo_id) = two_players();
    let at = state.players[&1].pos();
    let cart = state.summon_entity("minecraft:minecart", at, None).unwrap();
    board(&mut state, cart);
    state.tick(Instant::now());
    clear(&alex);
    clear(&bravo);
    destroy_vehicle(&mut state, cart, bravo_id);
    state.tick(Instant::now());
    state.tick(Instant::now());
    assert_eq!(
        dismount_packets(&alex, cart),
        [Sent::Passengers(vec![]), Sent::Position, Sent::Removed]
    );
    // The source's tracker never runs for a removed vehicle: the viewer gets the
    // removal only.
    let viewer: Vec<Sent> = dismount_packets(&bravo, cart)
        .into_iter()
        .filter(|sent| *sent != Sent::Position)
        .collect();
    assert_eq!(viewer, [Sent::Removed]);
}

#[test]
fn two_riders_of_a_destroyed_boat_each_get_the_list_after_their_own_removal() {
    let (mut state, alex, bravo, alex_id, bravo_id) = two_players();
    let at = state.players[&1].pos();
    let boat = state.summon_entity("minecraft:oak_boat", at, None).unwrap();
    board(&mut state, boat);
    mount_as(&mut state, bravo_id, boat);
    state.tick(Instant::now());
    let listed = state.block_changes.context.entities.get(boat).unwrap();
    assert_eq!(listed.base.passenger_ids, [alex_id, bravo_id]);
    clear(&alex);
    clear(&bravo);
    destroy_vehicle(&mut state, boat, bravo_id);
    state.tick(Instant::now());
    state.tick(Instant::now());
    assert_eq!(
        dismount_packets(&alex, boat),
        [
            Sent::Passengers(vec![bravo_id]),
            Sent::Position,
            Sent::Removed
        ]
    );
    assert_eq!(
        dismount_packets(&bravo, boat),
        [Sent::Passengers(vec![]), Sent::Position, Sent::Removed]
    );
}

#[test]
fn a_player_with_a_mob_in_a_destroyed_boat_gets_the_mob_in_the_list() {
    let (mut state, alex, _bravo, _alex_id, bravo_id) = two_players();
    let at = state.players[&1].pos();
    let boat = state.summon_entity("minecraft:oak_boat", at, None).unwrap();
    let cow = state.summon_entity("minecraft:cow", at, None).unwrap();
    assert!(mount::mount(&mut state.level_blocks(), cow, boat));
    board(&mut state, boat);
    state.tick(Instant::now());
    clear(&alex);
    destroy_vehicle(&mut state, boat, bravo_id);
    state.tick(Instant::now());
    assert_eq!(
        dismount_packets(&alex, boat),
        [Sent::Passengers(vec![cow]), Sent::Position, Sent::Removed]
    );
}

/// `LivingEntity.dismountVehicle` of a removed vehicle: the rider's x and z at the higher
/// y, then the nearest free position within half the rider's box. A stone over the
/// western part of the seat pushes the rider east, clear of it.
#[allow(
    clippy::cast_possible_truncation,
    reason = "fixture coordinates near spawn"
)]
fn assert_placed_clear_of_a_low_ceiling(kind: &str) {
    let (mut state, _alex, _bravo, _alex_id, bravo_id) = two_players();
    let at = state.players[&1].pos();
    let floor = at.y.floor() as i32;
    let (bx, bz) = (at.x.floor() as i32 + 3, at.z.floor() as i32);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in bx - 1..=bx + 3 {
        assert!(state.level_blocks().set_block_default(
            BlockPos::new(x, floor - 1, bz),
            stone,
            UpdateFlags::CLIENTS
        ));
    }
    let spot = Vec3::new(f64::from(bx) + 1.1, f64::from(floor), f64::from(bz) + 0.5);
    let vehicle = state.summon_entity(kind, spot, None).unwrap();
    board(&mut state, vehicle);
    state.tick(Instant::now());
    assert!(state.level_blocks().set_block_default(
        BlockPos::new(bx, floor + 1, bz),
        stone,
        UpdateFlags::CLIENTS
    ));
    let seat = state.players[&1].pos();
    let vehicle_y = state
        .block_changes
        .context
        .entities
        .get(vehicle)
        .unwrap()
        .base
        .pos
        .y;
    destroy_vehicle(&mut state, vehicle, bravo_id);
    state.tick(Instant::now());
    let placed = state.players[&1].pos();
    assert!(
        (placed.x - (f64::from(bx) + 1.3)).abs() < 1e-5,
        "pushed out of the stone: {seat:?} -> {placed:?}"
    );
    assert!(
        (placed.y - seat.y.max(vehicle_y)).abs() < 1e-5,
        "{placed:?}"
    );
    assert!((placed.z - seat.z).abs() < 1e-5, "{placed:?}");
}

#[test]
fn a_destroyed_cart_under_a_low_ceiling_puts_its_rider_in_free_space() {
    assert_placed_clear_of_a_low_ceiling("minecraft:minecart");
}

#[test]
fn a_destroyed_boat_under_a_low_ceiling_puts_its_rider_in_free_space() {
    assert_placed_clear_of_a_low_ceiling("minecraft:oak_boat");
}

/// `SPLIT_ON_DEATH.convert` detaches the first rider while the slime is still in the
/// level: the rider lands on top of the slime, at the slime's x and z.
#[test]
fn a_splitting_slime_puts_its_rider_on_top_of_it() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let big = plank_nbt::Compound::new().with("Size", 3);
    let slime = state
        .summon_entity("minecraft:slime", at, Some(&big))
        .unwrap();
    let player_id = rider_on(&mut state, slime);
    lethal_hit(&mut state, slime, player_id);
    let mut top = None;
    for _ in 0..40 {
        if let Some(entity) = state.block_changes.context.entities.get(slime) {
            let pos = entity.base.pos;
            top = Some(Vec3::new(pos.x, entity.base.bounding_box()[4], pos.z));
        }
        if state.players[&1].vehicle().is_none() {
            break;
        }
        state.tick(Instant::now());
    }
    assert_eq!(state.players[&1].vehicle(), None);
    assert_eq!(Some(state.players[&1].pos()), top);
}

/// `ServerPlayer.startRiding` / `removeVehicle` and `LivingEntity.sendEffectToPassengers`:
/// a living mount's effects go to its player rider, on the way on, while ridden and on the
/// way off (before the passengers list and the dismount's position).
#[test]
fn a_living_mounts_effects_reach_its_rider_and_leave_with_it() {
    use plank_game::entity::mob::living;
    use plank_game::living::effects::MobEffectInstance;

    let effect = |name: &str| {
        plank_data::registry::static_registry("minecraft:mob_effect")
            .and_then(|registry| registry.id_of(name))
            .unwrap()
    };
    let (speed, strength) = (effect("minecraft:speed"), effect("minecraft:strength"));
    let wire = |id: u32| i32::try_from(id).unwrap();
    let (mut state, alex, bravo, alex_id, _bravo_id) = two_players();
    let at = state.players[&1].pos();
    let horse = state.summon_entity("minecraft:horse", at, None).unwrap();
    assert!(living::give_effect(
        &mut state.level_blocks(),
        horse,
        MobEffectInstance::new(speed, 2000, 0)
    ));
    state.tick(Instant::now());
    clear(&alex);
    clear(&bravo);
    board(&mut state, horse);
    assert_eq!(
        dismount_packets(&alex, horse),
        [
            Sent::Position,
            Sent::Effect(wire(speed)),
            Sent::Passengers(vec![alex_id]),
        ]
    );
    state.tick(Instant::now());
    clear(&alex);
    assert!(living::give_effect(
        &mut state.level_blocks(),
        horse,
        MobEffectInstance::new(strength, 2000, 0)
    ));
    state.tick(Instant::now());
    assert_eq!(
        dismount_packets(&alex, horse),
        [Sent::Effect(wire(strength))]
    );
    // `sendEffectToPassengers` never asks the client to blend the effect in.
    let blended = packets(&alex)
        .iter()
        .filter(|(kind, _)| *kind == cb::UPDATE_MOB_EFFECT)
        .any(|(_, body)| {
            decode::<plank_protocol::packets::play::UpdateMobEffect>(body).flags & 8 != 0
        });
    assert!(!blended, "no blend bit for a passenger");
    clear(&alex);
    assert!(living::clear_effect(
        &mut state.level_blocks(),
        horse,
        strength
    ));
    state.tick(Instant::now());
    assert_eq!(
        dismount_packets(&alex, horse),
        [Sent::EffectRemoved(wire(strength))]
    );
    clear(&alex);
    {
        let (mut world, mut players) = state.entity_phase_parts();
        assert!(mount::dismount_player(&mut world, &mut players, alex_id));
    }
    assert_eq!(
        dismount_packets(&alex, horse),
        [
            Sent::EffectRemoved(wire(speed)),
            Sent::Passengers(vec![]),
            Sent::Position
        ]
    );
    assert!(
        !dismount_packets(&bravo, horse)
            .iter()
            .any(|sent| matches!(sent, Sent::Effect(_) | Sent::EffectRemoved(_))),
        "a viewer gets no effect packet"
    );
}
