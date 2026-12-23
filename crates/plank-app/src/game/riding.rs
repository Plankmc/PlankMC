//! The riding packet rules of the game (M11d SK-R): the player-input packet's movement
//! keys become the player's [`RideInput`], which a ridden mob reads on its travel.
//!
//! The set-passengers packet, the move-vehicle correction, the sneak dismount and the jump
//! bar are later slices; the vehicle-side passenger diff already exists in the generic
//! tracker.

use plank_data::shapes::Aabb;
use plank_game::entity::RemovalReason;
use plank_game::entity::nbt::{self, Decoded};
use plank_game::entity::riding::RideInput;
use plank_game::entity::store::EntityStore;
use plank_game::entity::vehicle::record::VehicleKind;
use plank_game::world::BlockWorld as _;
use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{self, input_flags};
use plank_types::Vec3;

use super::ServerState;
use super::player::Player;

/// The area `player` touches items, orbs, arrows and pufferfish in, with the box of its pose
/// and of the vehicle it rides.
pub(in crate::game) fn pickup_area(player: &Player, store: &EntityStore) -> Aabb {
    let vehicle = player
        .vehicle()
        .and_then(|id| store.get(id))
        .map(plank_game::entity::Entity::bounding_box);
    plank_game::entity::riding::pickup_area(player.pose_box(player.pos()), vehicle)
}

/// The movement keys of a player-input packet's `flags` (vanilla's `Input` bits).
pub(crate) fn ride_input(flags: u8) -> RideInput {
    RideInput {
        forward: flags & input_flags::FORWARD != 0,
        backward: flags & input_flags::BACKWARD != 0,
        left: flags & input_flags::LEFT != 0,
        right: flags & input_flags::RIGHT != 0,
        jump: flags & input_flags::JUMP != 0,
        sneak: flags & input_flags::SHIFT != 0,
        sprint: flags & input_flags::SPRINT != 0,
        // The pitch is a look value the level fills from the rider before steering.
    }
}

/// `handlePlayerInput`'s riding part: keep the client's held keys on the player.
pub(crate) fn on_player_input(player: &mut Player, flags: u8) {
    player.set_ride_input(ride_input(flags));
}

/// `handlePlayerCommand`'s riding-jump actions (`START_RIDING_JUMP`, `STOP_RIDING_JUMP`):
/// the charge goes to the player and the controlled mob's kind hooks run through the game's
/// [`plank_game::entity::riding::on_jump_command`] in an entity-phase port.
pub(crate) fn on_jump_command(
    state: &mut ServerState,
    connection: ConnectionId,
    start: bool,
    power: i32,
) {
    let Some(entity_id) = state.players.get(&connection).map(Player::entity_id) else {
        return;
    };
    let (mut world, mut players) = state.entity_phase_parts();
    plank_game::entity::riding::on_jump_command(&mut world, &mut players, entity_id, start, power);
    state.refresh_store_records();
}

/// `handlePlayerCommand`'s `OPEN_INVENTORY`: the ridden vehicle's custom screen (a horse's
/// or a camel's, a chest boat's chest) when it has one.
pub(crate) fn on_open_inventory(state: &mut ServerState, connection: ConnectionId) {
    let Some(vehicle) = state.players.get(&connection).and_then(Player::vehicle) else {
        return;
    };
    let Some(entity) = state.block_changes.context.entities.get(vehicle) else {
        return;
    };
    match &entity.kind {
        plank_game::entity::EntityKind::Mob(mob)
            if plank_game::entity::mob::kinds::horse::opens_mount_screen(mob) =>
        {
            super::containers::open_mount_screen(state, connection, vehicle);
        }
        plank_game::entity::EntityKind::Vehicle(record)
            if matches!(record.kind, VehicleKind::Boat { chest: true, .. }) =>
        {
            super::containers::open_and_announce(state, connection, vehicle, |state| {
                super::containers::open_chest_boat(state, connection, vehicle);
            });
        }
        _ => {}
    }
}

impl ServerState {
    /// `ServerPlayer.getKnownMovement` of `connection`'s player
    /// ([`plank_game::entity::riding::player_known_movement`]).
    pub(in crate::game) fn known_movement_of(&mut self, connection: ConnectionId) -> Vec3 {
        let Some(player) = self.players.get(&connection) else {
            return Vec3::ZERO;
        };
        let (id, vehicle, own) = (
            player.entity_id(),
            player.vehicle(),
            player.vitals().known_movement,
        );
        if vehicle.is_none() {
            return own;
        }
        let facts = self.player_facts();
        let world = self.level_blocks().with_players(facts);
        plank_game::entity::riding::player_known_movement(&world, id, vehicle, own)
    }

    /// `ServerPlayer.getKnownSpeed` of `connection`'s player
    /// ([`plank_game::entity::riding::player_known_speed`]).
    pub(in crate::game) fn known_speed_of(&mut self, connection: ConnectionId) -> Vec3 {
        let Some(player) = self.players.get(&connection) else {
            return Vec3::ZERO;
        };
        let (id, vehicle, own) = (
            player.entity_id(),
            player.vehicle(),
            player.vitals().known_movement,
        );
        if vehicle.is_none() {
            return own;
        }
        let facts = self.player_facts();
        let world = self.level_blocks().with_players(facts);
        plank_game::entity::riding::player_known_speed(&world, id, vehicle, own)
    }
}

/// `handleMoveVehicle`: the client moved the vehicle it controls (Paper's correction rules
/// live in the player's movement state). The vehicle landing queues its `causeFallDamage`,
/// and the rider's fall damage arrives as a `PlayerFall` event.
pub(crate) fn on_move_vehicle(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &play::MoveVehicle,
) {
    let settings = state.settings.clone();
    let (mut world, players) = state.entity_phase_parts();
    let Some(player) = players.players.get_mut(&connection) else {
        return;
    };
    player.handle_move_vehicle(packet, &mut world, &settings);
    // The vehicle moved: the chunk manager's disk form of the records follows.
    state.refresh_store_records();
}

/// `handlePaddleBoat`: the client reports the paddles of the boat it controls; only
/// the controlling rider's packet sets them (`getControlledVehicle() instanceof
/// AbstractBoat`).
pub(crate) fn on_paddle_boat(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &play::PaddleBoat,
) {
    let Some(vehicle) = state.players.get(&connection).and_then(Player::vehicle) else {
        return;
    };
    let Some(player_id) = state.players.get(&connection).map(Player::entity_id) else {
        return;
    };
    let (mut world, players) = state.entity_phase_parts();
    if plank_game::entity::riding::controlling_player(world.as_dyn(), &players, vehicle)
        != Some(player_id)
    {
        return;
    }
    plank_game::entity::vehicle::boat::set_paddle_state(
        &mut world,
        vehicle,
        packet.left,
        packet.right,
    );
}

/// `ServerPlayer.causeFallDamage` of a vehicle's landing propagated to the player
/// ([`plank_game::entity::events::EntityEvent::PlayerFall`]): the player's own fall rule, the
/// same function as the player's own landing (mayfly, statistic, impulse, sounds, hurt).
pub(in crate::game) fn hurt_rider_fall(
    state: &mut ServerState,
    target: i32,
    fall: &plank_game::entity::physics::movement::FallDamage,
) {
    let Some(connection) = state.connection_of(target) else {
        return;
    };
    let facts = state.player_facts();
    let Some(own) = facts.iter().find(|f| f.entity_id == target).copied() else {
        return;
    };
    let outcome = state.with_player_living(connection, &facts, |living, _body, ctx| {
        let mut fall = fall.clone();
        plank_game::living::tick::cause_player_fall(living, ctx, &mut fall, own.feet.y)
    });
    let Some((_, events)) = outcome else {
        return;
    };
    state.apply_living_events(connection, events);
}

/// `FoodOnAStickItem.use` (M11d RD): when the player rides a mob it controls and `stack` is
/// that mob's steering item (a carrot on a stick for a pig, a warped fungus on a stick for a
/// strider), the mob boosts and the stack wears, becoming a fishing rod when it breaks.
/// Whether a boost started (the caller stores the changed stack).
pub(crate) fn try_use_on_a_stick(
    state: &mut ServerState,
    connection: ConnectionId,
    stack: &mut ItemStack,
    creative: bool,
) -> bool {
    let Some(player_id) = state.players.get(&connection).map(Player::entity_id) else {
        return false;
    };
    let (mut world, mut players) = state.entity_phase_parts();
    plank_game::entity::mob::steer::use_on_a_stick(
        &mut world,
        &mut players,
        player_id,
        stack,
        creative,
    )
}

/// `stopRiding` of the player on `connection`: the exit events can refuse it.
pub(crate) fn stop_riding(state: &mut ServerState, connection: ConnectionId) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    if player.vehicle().is_none() {
        return;
    }
    let id = player.entity_id();
    let (mut world, mut players) = state.entity_phase_parts();
    plank_game::entity::mount::dismount_player(&mut world, &mut players, id);
    state.refresh_store_records();
}

/// `set_passengers` of `vehicle` to its trackers at once (a mount or dismount
/// just made between ticks, as the tracker pass of the same tick sends it in
/// vanilla), with the tracker diff marked sent so it does not repeat it.
pub(crate) fn announce_passengers(state: &mut ServerState, vehicle: i32) {
    let Some(passengers) = state
        .block_changes
        .context
        .entities
        .get(vehicle)
        .map(|e| e.base.passenger_ids.clone())
    else {
        return;
    };
    let packet = plank_protocol::packets::play::SetPassengers {
        vehicle: plank_protocol::types::VarInt(vehicle),
        passengers: passengers
            .iter()
            .copied()
            .map(plank_protocol::types::VarInt)
            .collect(),
    };
    if let Ok(bytes) = plank_protocol::encode_packet(&packet) {
        let bytes = bytes::Bytes::from(bytes);
        state
            .tracking
            .send_to_entity_viewers(vehicle, &bytes, &mut state.players);
    }
    state.tracking.note_passengers_sent(vehicle, &passengers);
}

/// A forced dismount of the player on `connection` (death, dimension change): the exit
/// events fire but cannot cancel, and the placement runs.
pub(crate) fn dismount_now(state: &mut ServerState, connection: ConnectionId) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    let Some(vehicle) = player.vehicle() else {
        return;
    };
    let id = player.entity_id();
    let (mut world, mut players) = state.entity_phase_parts();
    plank_game::entity::mount::force_dismount_player(&mut world, &mut players, id);
    state.refresh_store_records();
    announce_passengers(state, vehicle);
}

/// The int words of a UUID, most significant first (vanilla's `UUIDUtil` NBT form).
fn uuid_ints(uuid: u128) -> [i32; 4] {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the low 32 bits of the shifted UUID"
    )]
    let word = |shift: u32| ((uuid >> shift) as u32).cast_signed();
    [word(96), word(64), word(32), word(0)]
}

/// The UUID of its four int words.
fn uuid_of(words: &[i32]) -> Option<u128> {
    let [w0, w1, w2, w3] = <[i32; 4]>::try_from(words).ok()?;
    #[allow(clippy::cast_sign_loss, reason = "the words are unsigned bits")]
    let word = |w: i32| u128::from(w as u32);
    Some((word(w0) << 96) | (word(w1) << 64) | (word(w2) << 32) | word(w3))
}

/// Every id of the stack rooted at `id`, the root first then its passengers recursively.
fn collect_stack(store: &EntityStore, id: i32, ids: &mut Vec<i32>) {
    ids.push(id);
    if let Some(entity) = store.get(id) {
        for passenger in &entity.base.passenger_ids {
            collect_stack(store, *passenger, ids);
        }
    }
}

/// What `saveParentVehicle` finds under a player.
enum RiddenStack {
    /// Not riding, or nothing that can be saved.
    None,
    /// Another player is aboard: the stack stays with the level.
    Shared,
    /// The player alone: the `RootVehicle` compound and the stack's entity ids, root first.
    Alone(Compound, Vec<i32>),
}

fn ridden_stack(store: &EntityStore, player: &Player) -> RiddenStack {
    let Some(ridden) = player.vehicle() else {
        return RiddenStack::None;
    };
    let Some(attached) = store.get(ridden) else {
        return RiddenStack::None;
    };
    let attach = attached.base.uuid;
    let mut root = ridden;
    while let Some(up) = store.get(root).and_then(|e| e.base.vehicle) {
        root = up;
    }
    let Some(root_entity) = store.get(root) else {
        return RiddenStack::None;
    };
    // The count the chunk records go by, so a stack is in exactly one of the two.
    if store.player_passengers(root_entity) != 1 {
        return RiddenStack::Shared;
    }
    let lookup = |id: i32| store.get(id);
    let Some(entity) = nbt::encode_root(root_entity, &lookup) else {
        return RiddenStack::None;
    };
    let mut ids = Vec::new();
    collect_stack(store, root, &mut ids);
    let mut compound = Compound::new();
    compound.insert("Attach", Tag::IntArray(uuid_ints(attach).to_vec()));
    compound.insert("Entity", Tag::Compound(entity));
    RiddenStack::Alone(compound, ids)
}

/// The `RootVehicle` of a player riding in the level whose entities `store` holds, from the
/// live entities and leaving them where they are; `None` when nothing is saved with the player.
pub(crate) fn live_root_vehicle(store: &EntityStore, player: &Player) -> Option<Compound> {
    match ridden_stack(store, player) {
        RiddenStack::Alone(compound, _) => Some(compound),
        RiddenStack::None | RiddenStack::Shared => None,
    }
}

/// The save of a player who stays in the level (the rolling save and `/save-all`): a ridden
/// stack goes into `RootVehicle` from the live entities and stays where it is.
pub(crate) fn save_player_riding(
    state: &mut ServerState,
    connection: ConnectionId,
    world_uuid: Option<uuid::Uuid>,
) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    let stack = live_root_vehicle(&state.block_changes.context.entities, player);
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let riding = stack.is_some();
    if riding {
        player.set_root_vehicle(stack);
    }
    super::save_player(state.storage.as_ref(), world_uuid, player);
    if riding {
        player.set_root_vehicle(None);
    }
}

/// `ServerPlayer.saveParentVehicle` at logout (M11d SK-R3): the root stack of a riding player
/// is encoded into `RootVehicle` on the player data (`Attach` is the directly ridden UUID,
/// `Entity` the root with its non-player passengers; players never serialize) and the stack
/// leaves the level, so a rejoin cannot duplicate it. Vanilla does this only when the root
/// vehicle carries exactly one player (`hasExactlyOnePlayerPassenger`, in both
/// `saveParentVehicle` and `PlayerList.remove`): with another player aboard the leaver just
/// dismounts and the vehicle stays with them.
pub(crate) fn save_root_vehicle(state: &mut ServerState, player: &mut Player) {
    let Some(ridden) = player.vehicle() else {
        return;
    };
    let stack = ridden_stack(&state.block_changes.context.entities, player);
    let leaver = player.entity_id();
    if !matches!(stack, RiddenStack::None) {
        // `PlayerList.remove`: the player stops riding, before the stack of a lone rider
        // leaves.
        plank_game::entity::mount::leave_at_logout(&mut state.level_blocks(), leaver, ridden);
        state.drain_entity_events();
    }
    let (saved, ids) = match stack {
        RiddenStack::None => return,
        // Not the root's only player: nothing is saved with the leaver and the stack
        // stays; the detach gives up only the leaver's seat (vanilla's `unRide`).
        RiddenStack::Shared => {
            player.set_root_vehicle(None);
            player.set_vehicle(None);
            if let Some(direct) = state.block_changes.context.entities.get_mut(ridden) {
                direct.base.passenger_ids.retain(|id| *id != leaver);
            }
            state.refresh_store_records();
            return;
        }
        RiddenStack::Alone(saved, ids) => (saved, ids),
    };
    player.set_root_vehicle(Some(saved));
    player.set_vehicle(None);
    for id in ids {
        state.tracking.remove_entity(id, &mut state.players);
        state
            .block_changes
            .context
            .entities
            .remove(id, RemovalReason::UnloadedWithPlayer);
    }
    // The stack left the level: its disk form must leave the chunk records too, or a save
    // would write the vehicle beside `RootVehicle` and a reload would hold a duplicate UUID.
    state.refresh_store_records();
}

/// `ServerPlayer.loadAndSpawnParentVehicle` at join (M11d SK-R3): the saved stack is loaded
/// once with its passengers, the player reattaches to the entity named by `Attach` (the
/// direct vehicle, not merely the root), and a stack whose attachment cannot be found is
/// discarded so the player joins standing.
pub(crate) fn restore_root_vehicle(state: &mut ServerState, connection: ConnectionId) {
    let Some(player) = state.players.get_mut(&connection) else {
        return;
    };
    let Some(saved) = player.take_root_vehicle() else {
        return;
    };
    let player_id = player.entity_id();
    let attach = match saved.get("Attach") {
        Some(Tag::IntArray(words)) => uuid_of(words),
        _ => None,
    };
    let Some(entity) = saved.compound("Entity").cloned() else {
        return;
    };
    let Decoded::Record(record) = nbt::decode(&entity) else {
        return;
    };
    let mut added = Vec::new();
    let Some(root) = state.add_with_passengers(*record, None, &mut added) else {
        return;
    };
    for id in &added {
        state.pair_store_entity(*id);
    }
    let is_mob = matches!(
        state
            .block_changes
            .context
            .entities
            .get(root)
            .map(|e| &e.kind),
        Some(plank_game::entity::EntityKind::Mob(_))
    );
    if is_mob {
        plank_game::entity::mob::spawn::on_added(&mut state.level_blocks(), root);
    }
    let target = attach.and_then(|attach| {
        added.iter().copied().find(|id| {
            state
                .block_changes
                .context
                .entities
                .get(*id)
                .is_some_and(|e| e.base.uuid == attach)
        })
    });
    let Some(target) = target else {
        // A missing or mismatched `Attach`: discard the loaded root, join standing. Its
        // passengers are ejected and stay in the level, as `Entity.setRemoved` ejects them
        // (the RootVehicle oracle's `boat_missing` case keeps the zombie).
        let riders = state
            .block_changes
            .context
            .entities
            .get(root)
            .map_or_else(Vec::new, |e| e.base.passenger_ids.clone());
        for rider in riders {
            if let Some(entity) = state.block_changes.context.entities.get_mut(rider) {
                entity.base.vehicle = None;
            }
        }
        state.tracking.remove_entity(root, &mut state.players);
        state
            .block_changes
            .context
            .entities
            .remove(root, RemovalReason::Discarded);
        return;
    };
    let (mut world, mut players) = state.entity_phase_parts();
    plank_game::entity::mount::mount_player_on_join(&mut world, &mut players, player_id, target);
    state.refresh_store_records();
}
