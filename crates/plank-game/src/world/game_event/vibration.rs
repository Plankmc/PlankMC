//! The vibration system (M11c2 GE): vanilla's `VibrationSystem`, `VibrationSelector`,
//! `VibrationInfo` and `VibrationSystem.User` over Plank's world.
//!
//! A vibration receiver (a sculk sensor, a shrieker, a warden, an allay later) owns a
//! [`VibrationData`] and implements [`VibrationUser`]. The dispatcher delivers a game event
//! to its [`GameEventListener`] (usually a
//! [`VibrationListener`] wrapping both): [`handle_event`] filters the event (listenable tag,
//! sneaking, dampening), checks the user, tests occlusion and stores the signal as a
//! candidate of the [`VibrationSelector`]. [`tick`] then chooses the candidate, counts its
//! travel time down and delivers it to the user, sending the vibration particle to the
//! level's outbox ([`crate::world::WorldContext::vibration_particles`]).
//!
//! Everything here is deterministic: no random is drawn.

use std::fmt;

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use crate::entity::{EntityKind, EntityRef};
use crate::world::{BlockWorld, Direction};

use super::events::{GameEvent, GameEventContext, VibrationTag};
use super::listener::GameEventListener;
use super::registry::floor_to_i32;

/// `VibrationSystem.NO_VIBRATION_FREQUENCY`.
pub const NO_FREQUENCY: u8 = super::events::NO_FREQUENCY;

/// The NBT key of a receiver's vibration data (`VibrationSystem.Data.NBT_TAG_KEY`).
pub const NBT_TAG_KEY: &str = "listener";

/// Where a vibration is going: a block position or an entity (with a y offset).
///
/// Vanilla's `PositionSource` (`BlockPositionSource` and `EntityPositionSource`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PositionSource {
    /// The centre of a block.
    Block(BlockPos),
    /// An entity's position plus `y_offset`.
    Entity {
        /// The entity.
        entity: EntityRef,
        /// The vertical offset.
        y_offset: f32,
    },
}

impl PositionSource {
    /// The position in `world`, `None` when the entity is gone.
    pub fn position(self, world: &dyn BlockWorld) -> Option<Vec3> {
        match self {
            Self::Block(pos) => Some(Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            )),
            Self::Entity { entity, y_offset } => {
                let pos = entity_position(world, entity)?;
                Some(Vec3::new(pos.x, pos.y + f64::from(y_offset), pos.z))
            }
        }
    }
}

/// The vibration particle a receiver sends toward itself (`VibrationParticleOption`), kept
/// in the level's outbox for the application to send.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VibrationParticle {
    /// Where the particle starts.
    pub pos: Vec3,
    /// Where it flies.
    pub destination: PositionSource,
    /// Ticks until it arrives.
    pub arrival_ticks: i32,
}

/// One vibration signal (`VibrationInfo`): the event, the distance to the receiver, where
/// it happened and the UUIDs of its source and of a projectile's owner.
#[derive(Debug, Clone, PartialEq)]
pub struct VibrationInfo {
    /// The event.
    pub event: GameEvent,
    /// Distance from the origin to the receiver, as a `f32` (vanilla's cast).
    pub distance: f32,
    /// The origin.
    pub pos: Vec3,
    /// The source entity's UUID.
    pub source: Option<u128>,
    /// The projectile owner's UUID.
    pub projectile_owner: Option<u128>,
}

impl VibrationInfo {
    /// A signal from `origin` to a receiver at `destination`.
    pub fn new(
        event: GameEvent,
        origin: Vec3,
        destination: Vec3,
        source: Option<u128>,
        projectile_owner: Option<u128>,
    ) -> Self {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "vanilla casts the double distance to float"
        )]
        let distance = origin.distance_squared(destination).sqrt() as f32;
        Self {
            event,
            distance,
            pos: origin,
            source,
            projectile_owner,
        }
    }

    /// The vibration frequency of its event.
    pub fn frequency(&self) -> u8 {
        self.event.frequency()
    }

    /// The saved form (`VibrationInfo.CODEC`): `game_event`, `distance`, `pos`, and the
    /// optional `source` and `projectile_owner` UUIDs as int arrays.
    pub fn encode(&self) -> Compound {
        let mut compound = Compound::new()
            .with("game_event", self.event.name())
            .with("distance", self.distance)
            .with(
                "pos",
                Tag::List(vec![
                    Tag::Double(self.pos.x),
                    Tag::Double(self.pos.y),
                    Tag::Double(self.pos.z),
                ]),
            );
        if let Some(source) = self.source {
            compound.insert("source", uuid_tag(source));
        }
        if let Some(owner) = self.projectile_owner {
            compound.insert("projectile_owner", uuid_tag(owner));
        }
        compound
    }

    /// Reads [`VibrationInfo::encode`]; `None` when the event or a required field is
    /// missing or invalid.
    pub fn decode(compound: &Compound) -> Option<Self> {
        let event = GameEvent::from_name(compound.string("game_event")?)?;
        let distance = compound.float("distance")?;
        let pos = compound.numbers("pos")?;
        if pos.len() != 3 {
            return None;
        }
        Some(Self {
            event,
            distance,
            pos: Vec3::new(pos[0], pos[1], pos[2]),
            source: compound.int_array("source").and_then(uuid_from_ints),
            projectile_owner: compound
                .int_array("projectile_owner")
                .and_then(uuid_from_ints),
        })
    }
}

/// A UUID as vanilla's `UUIDUtil.CODEC` writes it: four ints, most significant first.
fn uuid_tag(uuid: u128) -> Tag {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "java's (int) of a 64-bit half"
    )]
    let ints = [
        (uuid >> 96) as i32,
        (uuid >> 64) as i32,
        (uuid >> 32) as i32,
        uuid as i32,
    ];
    Tag::IntArray(ints.to_vec())
}

/// Reads [`uuid_tag`].
fn uuid_from_ints(ints: &[i32]) -> Option<u128> {
    let [a, b, c, d] = ints else {
        return None;
    };
    let part = |value: i32| u128::from(value.cast_unsigned());
    Some((part(*a) << 96) | (part(*b) << 64) | (part(*c) << 32) | part(*d))
}

/// The vibration selector (`VibrationSelector`): keeps the best candidate of one game tick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VibrationSelector {
    /// The kept signal and the tick it was added at.
    current: Option<(VibrationInfo, i64)>,
}

impl VibrationSelector {
    /// An empty selector.
    pub fn new() -> Self {
        Self::default()
    }

    /// The kept signal and its tick.
    pub fn current(&self) -> Option<(&VibrationInfo, i64)> {
        self.current.as_ref().map(|(info, tick)| (info, *tick))
    }

    /// Offers `new` at `tick`: replaces the kept one only at the same tick, when it is
    /// nearer, or as near with a higher frequency (vanilla's `shouldReplaceVibration`).
    pub fn add_candidate(&mut self, new: VibrationInfo, tick: i64) {
        if self.should_replace(&new, tick) {
            self.current = Some((new, tick));
        }
    }

    fn should_replace(&self, new: &VibrationInfo, tick: i64) -> bool {
        let Some((previous, previous_tick)) = &self.current else {
            return true;
        };
        if tick != *previous_tick {
            return false;
        }
        match new.distance.partial_cmp(&previous.distance) {
            Some(std::cmp::Ordering::Less) => true,
            Some(std::cmp::Ordering::Greater) => false,
            _ => new.frequency() > previous.frequency(),
        }
    }

    /// The kept signal when it was added before `time` (`chosenCandidate`).
    pub fn chosen_candidate(&self, time: i64) -> Option<VibrationInfo> {
        self.current
            .as_ref()
            .filter(|(_, tick)| *tick < time)
            .map(|(info, _)| info.clone())
    }

    /// Forgets the kept signal (after it was chosen).
    pub fn start_over(&mut self) {
        self.current = None;
    }

    /// The saved form.
    pub fn encode(&self) -> Compound {
        let mut compound = Compound::new();
        match &self.current {
            Some((info, tick)) => {
                compound.insert("event", info.encode());
                compound.insert("tick", *tick);
            }
            None => {
                compound.insert("tick", -1i64);
            }
        }
        compound
    }

    /// Reads [`VibrationSelector::encode`].
    pub fn decode(compound: &Compound) -> Self {
        let tick = compound.long("tick").unwrap_or(-1);
        let current = compound
            .compound("event")
            .and_then(VibrationInfo::decode)
            .map(|info| (info, tick));
        Self { current }
    }
}

/// A receiver's vibration state (`VibrationSystem.Data`), saved under `listener`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VibrationData {
    current: Option<VibrationInfo>,
    travel_time: i32,
    selector: VibrationSelector,
    reload_particle: bool,
}

impl VibrationData {
    /// Fresh data.
    pub fn new() -> Self {
        Self::default()
    }

    /// The signal in flight.
    pub fn current(&self) -> Option<&VibrationInfo> {
        self.current.as_ref()
    }

    /// Sets the signal in flight.
    pub fn set_current(&mut self, current: Option<VibrationInfo>) {
        self.current = current;
    }

    /// Ticks left before the signal arrives.
    pub fn travel_time(&self) -> i32 {
        self.travel_time
    }

    /// Sets the ticks left.
    pub fn set_travel_time(&mut self, ticks: i32) {
        self.travel_time = ticks;
    }

    /// One tick less, never below zero.
    pub fn decrement_travel_time(&mut self) {
        self.travel_time = (self.travel_time - 1).max(0);
    }

    /// Whether the particle must be resent (after a reload).
    pub fn should_reload_particle(&self) -> bool {
        self.reload_particle
    }

    /// Sets the particle reload flag.
    pub fn set_reload_particle(&mut self, reload: bool) {
        self.reload_particle = reload;
    }

    /// The candidate selector.
    pub fn selector(&self) -> &VibrationSelector {
        &self.selector
    }

    /// The candidate selector, mutable.
    pub fn selector_mut(&mut self) -> &mut VibrationSelector {
        &mut self.selector
    }

    /// The saved form (`VibrationSystem.Data.CODEC`): `event` (optional), `selector` and
    /// `event_delay`.
    pub fn encode(&self) -> Compound {
        let mut compound = Compound::new();
        if let Some(info) = &self.current {
            compound.insert("event", info.encode());
        }
        compound.insert("selector", self.selector.encode());
        compound.insert("event_delay", self.travel_time);
        compound
    }

    /// Reads [`VibrationData::encode`]; a decoded receiver resends its particle.
    pub fn decode(compound: &Compound) -> Self {
        Self {
            current: compound.compound("event").and_then(VibrationInfo::decode),
            travel_time: compound.int("event_delay").unwrap_or(0),
            selector: compound
                .compound("selector")
                .map_or_default(VibrationSelector::decode),
            reload_particle: true,
        }
    }
}

/// What a vibration receiver asks of its owner (`VibrationSystem.User`).
pub trait VibrationUser {
    /// `getListenerRadius`.
    fn listener_radius(&self) -> i32;

    /// Where the receiver is (`getPositionSource`).
    fn position_source(&self) -> PositionSource;

    /// The receiver's position in `world`.
    fn position(&self, world: &dyn BlockWorld) -> Option<Vec3> {
        self.position_source().position(world)
    }

    /// `canReceiveVibration`: the owner's own rule (redstone signal, digging, ...).
    fn can_receive(
        &mut self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        event: GameEvent,
        context: &GameEventContext,
    ) -> bool;

    /// `onReceiveVibration`: the signal arrived.
    fn on_receive(
        &mut self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        event: GameEvent,
        source: Option<EntityRef>,
        projectile_owner: Option<EntityRef>,
        distance: f32,
    );

    /// `getListenableEvents`.
    fn listenable_events(&self) -> VibrationTag {
        VibrationTag::Vibrations
    }

    /// `canTriggerAvoidVibration` (the advancement trigger of players).
    fn can_trigger_avoid_vibration(&self) -> bool {
        false
    }

    /// `requiresAdjacentChunksToBeTicking`.
    fn requires_adjacent_chunks_to_be_ticking(&self) -> bool {
        false
    }

    /// `calculateTravelTimeInTicks`: vanilla floors the distance.
    fn calculate_travel_time(&self, distance: f32) -> i32 {
        floor_travel_time(distance)
    }

    /// `isValidVibration`: listenable tag, spectator, sneaking and dampening rules.
    fn is_valid_vibration(&self, event: GameEvent, context: &GameEventContext) -> bool {
        if !self.listenable_events().contains(event) {
            return false;
        }
        if context.source.is_some() {
            let flags = context.source_flags;
            if flags.spectator {
                return false;
            }
            if flags.stepping_carefully && event.ignored_when_sneaking() {
                return false;
            }
            if flags.dampens_vibrations {
                return false;
            }
        }
        if let Some(state) = context.affected_state
            && block_is_in_tag(state, "minecraft:dampens_vibrations")
        {
            return false;
        }
        true
    }

    /// `onDataChanged`: the owner saves or syncs its changed data.
    fn on_data_changed(&mut self, _world: &mut dyn BlockWorld) {}
}

/// `Mth.floor` of a vibration distance, as an `i32`.
pub fn floor_travel_time(distance: f32) -> i32 {
    floor_to_i32(f64::from(distance))
}

/// `VibrationSystem.getRedstoneStrengthForDistance`: a sensor's redstone power for a
/// vibration `distance` blocks away, at most 15 and at least 1.
pub fn redstone_strength_for_distance(distance: f32, listener_radius: i32) -> i32 {
    let power_scale = 15.0 / f64::from(listener_radius);
    (15 - floor_to_i32(power_scale * f64::from(distance))).max(1)
}

/// `VibrationSystem.Listener.distanceBetweenInBlocks`: the Euclidean distance between two
/// block positions.
pub fn block_distance(origin: BlockPos, destination: BlockPos) -> f32 {
    let dx = f64::from(origin.x - destination.x);
    let dy = f64::from(origin.y - destination.y);
    let dz = f64::from(origin.z - destination.z);
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float distance")]
    let distance = (dx * dx + dy * dy + dz * dz).sqrt() as f32;
    distance
}

/// Hands one event to a receiver (`VibrationSystem.Listener.handleGameEvent`); returns
/// whether it became the signal in flight.
pub fn handle_event(
    world: &mut dyn BlockWorld,
    data: &mut VibrationData,
    user: &mut dyn VibrationUser,
    event: GameEvent,
    context: &GameEventContext,
    source_position: Vec3,
) -> bool {
    if data.current.is_some() {
        return false;
    }
    // `VibrationSystem.isValidVibration`: a sneaking player's avoided vibration fires
    // the avoid trigger for receivers that can trigger it (a sculk sensor).
    if user.can_trigger_avoid_vibration()
        && context.source_flags.stepping_carefully
        && event.ignored_when_sneaking()
        && let Some(crate::entity::EntityRef::Player(player)) = context.source
    {
        world
            .context()
            .award
            .trigger(player, crate::award::trigger::AVOID_VIBRATION);
    }
    if !user.is_valid_vibration(event, context) {
        return false;
    }
    let Some(destination) = user.position(world) else {
        return false;
    };
    let source_block = block_of(source_position);
    if !user.can_receive(world, source_block, event, context) {
        return false;
    }
    if is_occluded(world, source_position, destination) {
        return false;
    }
    let source = context.source.and_then(|entity| entity_uuid(world, entity));
    let projectile_owner = context
        .source
        .and_then(|entity| projectile_owner_uuid(world, entity));
    let info = VibrationInfo::new(
        event,
        source_position,
        destination,
        source,
        projectile_owner,
    );
    data.selector.add_candidate(info, world.game_time());
    true
}

/// Ticks a receiver's vibration state (`VibrationSystem.Ticker.tick`).
pub fn tick(world: &mut dyn BlockWorld, data: &mut VibrationData, user: &mut dyn VibrationUser) {
    if data.current.is_none() {
        try_select_and_schedule(world, data, user);
    }
    // A signal selected just now travels in this same tick.
    if data.current.is_none() {
        return;
    }
    // Read before the signal moves on.
    let was_travelling = data.travel_time > 0;
    try_reload_particle(world, data, user);
    data.decrement_travel_time();
    // A due signal reports what its delivery did: a refused one is no change.
    let changed = if data.travel_time > 0 {
        was_travelling
    } else {
        receive(world, data, user)
    };
    if changed {
        user.on_data_changed(world);
    }
}

fn try_select_and_schedule(
    world: &mut dyn BlockWorld,
    data: &mut VibrationData,
    user: &mut dyn VibrationUser,
) {
    let Some(info) = data.selector.chosen_candidate(world.game_time()) else {
        return;
    };
    let travel = user.calculate_travel_time(info.distance);
    data.current = Some(info.clone());
    data.travel_time = travel;
    world.context().vibration_particles.push(VibrationParticle {
        pos: info.pos,
        destination: user.position_source(),
        arrival_ticks: travel,
    });
    user.on_data_changed(world);
    data.selector.start_over();
}

fn try_reload_particle(
    world: &mut dyn BlockWorld,
    data: &mut VibrationData,
    user: &mut dyn VibrationUser,
) {
    if !data.reload_particle {
        return;
    }
    let Some(info) = data.current.clone() else {
        data.reload_particle = false;
        return;
    };
    let origin = info.pos;
    let destination = user.position(world).unwrap_or(origin);
    let travel = data.travel_time;
    let initial = user.calculate_travel_time(info.distance);
    let alpha = if initial == 0 {
        1.0
    } else {
        1.0 - f64::from(travel) / f64::from(initial)
    };
    let pos = Vec3::new(
        origin.x + alpha * (destination.x - origin.x),
        origin.y + alpha * (destination.y - origin.y),
        origin.z + alpha * (destination.z - origin.z),
    );
    world.context().vibration_particles.push(VibrationParticle {
        pos,
        destination: user.position_source(),
        arrival_ticks: travel,
    });
    data.reload_particle = false;
}

fn receive(
    world: &mut dyn BlockWorld,
    data: &mut VibrationData,
    user: &mut dyn VibrationUser,
) -> bool {
    let Some(info) = data.current.clone() else {
        return false;
    };
    let origin = block_of(info.pos);
    let destination = user.position(world).map_or(origin, block_of);
    if user.requires_adjacent_chunks_to_be_ticking() && !adjacent_chunks_ticking(world, destination)
    {
        return false;
    }
    let source = info.source.and_then(|uuid| entity_by_uuid(world, uuid));
    let projectile_owner = info
        .projectile_owner
        .and_then(|uuid| entity_by_uuid(world, uuid));
    let distance = block_distance(origin, destination);
    user.on_receive(
        world,
        origin,
        info.event,
        source,
        projectile_owner,
        distance,
    );
    data.current = None;
    true
}

/// Whether the 3×3 chunks around `pos` are loaded and block ticking
/// (`areAdjacentChunksTicking`).
fn adjacent_chunks_ticking(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let chunk = pos.chunk();
    for dx in -1..=1 {
        for dz in -1..=1 {
            let at = plank_types::ChunkPos::new(chunk.x + dx, chunk.z + dz);
            if !world.is_block_ticking(at)
                || !world.is_loaded(BlockPos::new(at.min_block_x(), pos.y, at.min_block_z()))
            {
                return false;
            }
        }
    }
    true
}

/// The ray-start nudge of the occlusion check, `Vec3.relative(direction, 1.0E-5F)`:
/// the official float widened to double.
const OCCLUSION_NUDGE: f64 = 1.0e-5_f32 as f64;

/// `VibrationSystem.Listener.isOccluded`: the vibration is blocked when the line from the
/// origin's block centre to the destination's, nudged in all six directions, meets an
/// `#minecraft:occludes_vibration_signals` block every time.
pub fn is_occluded(world: &dyn BlockWorld, origin: Vec3, destination: Vec3) -> bool {
    let from = block_centre(origin);
    let to = block_centre(destination);
    for direction in Direction::ALL {
        let nudge = match direction {
            Direction::Down => Vec3::new(0.0, -OCCLUSION_NUDGE, 0.0),
            Direction::Up => Vec3::new(0.0, OCCLUSION_NUDGE, 0.0),
            Direction::North => Vec3::new(0.0, 0.0, -OCCLUSION_NUDGE),
            Direction::South => Vec3::new(0.0, 0.0, OCCLUSION_NUDGE),
            Direction::West => Vec3::new(-OCCLUSION_NUDGE, 0.0, 0.0),
            Direction::East => Vec3::new(OCCLUSION_NUDGE, 0.0, 0.0),
        };
        let nudged = Vec3::new(from.x + nudge.x, from.y + nudge.y, from.z + nudge.z);
        if !line_meets(world, nudged, to, |state| {
            block_is_in_tag(state, "minecraft:occludes_vibration_signals")
        }) {
            return false;
        }
    }
    true
}

/// `BlockPos.containing(pos)`.
fn block_of(pos: Vec3) -> BlockPos {
    BlockPos::new(
        floor_to_i32(pos.x),
        floor_to_i32(pos.y),
        floor_to_i32(pos.z),
    )
}

/// `Vec3.atCenterOf(BlockPos.containing(pos))`.
fn block_centre(pos: Vec3) -> Vec3 {
    Vec3::new(
        f64::from(floor_to_i32(pos.x)) + 0.5,
        f64::from(floor_to_i32(pos.y)) + 0.5,
        f64::from(floor_to_i32(pos.z)) + 0.5,
    )
}

/// Whether the segment crosses a block whose state satisfies `predicate` (vanilla's
/// `traverseBlocks` walk).
fn line_meets(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    mut predicate: impl FnMut(u16) -> bool,
) -> bool {
    if from == to {
        return false;
    }
    // Vanilla nudges the endpoints by 1e-7 along the segment.
    let to_nudged = Vec3::new(
        to.x + 1.0e-7 * (to.x - from.x),
        to.y + 1.0e-7 * (to.y - from.y),
        to.z + 1.0e-7 * (to.z - from.z),
    );
    let from_nudged = Vec3::new(
        from.x + 1.0e-7 * (to.x - from.x),
        from.y + 1.0e-7 * (to.y - from.y),
        from.z + 1.0e-7 * (to.z - from.z),
    );
    let start = [from_nudged.x, from_nudged.y, from_nudged.z];
    let end = [to_nudged.x, to_nudged.y, to_nudged.z];
    let mut cell = [
        floor_to_i32(start[0]),
        floor_to_i32(start[1]),
        floor_to_i32(start[2]),
    ];
    if predicate(world.state(BlockPos::new(cell[0], cell[1], cell[2]))) {
        return true;
    }
    let mut sign = [0i32; 3];
    let mut delta = [f64::MAX; 3];
    let mut t = [f64::MAX; 3];
    for axis in 0..3 {
        let d = end[axis] - start[axis];
        sign[axis] = if d == 0.0 {
            0
        } else if d > 0.0 {
            1
        } else {
            -1
        };
        if sign[axis] != 0 {
            delta[axis] = f64::from(sign[axis]) / d;
            let frac = start[axis] - start[axis].floor();
            t[axis] = delta[axis] * if sign[axis] > 0 { 1.0 - frac } else { frac };
        }
    }
    while t[0] <= 1.0 || t[1] <= 1.0 || t[2] <= 1.0 {
        let axis = if t[0] < t[1] {
            if t[0] < t[2] { 0 } else { 2 }
        } else if t[1] < t[2] {
            1
        } else {
            2
        };
        cell[axis] += sign[axis];
        t[axis] += delta[axis];
        if predicate(world.state(BlockPos::new(cell[0], cell[1], cell[2]))) {
            return true;
        }
    }
    false
}

/// Whether the block of `state` is in the `minecraft:block` tag `tag`.
fn block_is_in_tag(state: u16, tag: &str) -> bool {
    let block = crate::world::block_id(state);
    plank_data::tags::registry_tag("minecraft:block", tag).is_some_and(|tag| tag.contains(block))
}

/// The position of `entity` in `world`.
pub fn entity_position(world: &dyn BlockWorld, entity: EntityRef) -> Option<Vec3> {
    match entity {
        EntityRef::Stored(id) => world.context_ref().entities.get(id).map(|e| e.base.pos),
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| player.feet),
    }
}

/// The UUID of `entity` in `world`.
pub fn entity_uuid(world: &dyn BlockWorld, entity: EntityRef) -> Option<u128> {
    match entity {
        EntityRef::Stored(id) => world.context_ref().entities.get(id).map(|e| e.base.uuid),
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| player.uuid),
    }
}

/// The entity of `world` with UUID `uuid`, players first (as `EntityReference.getEntity`
/// resolves them).
pub fn entity_by_uuid(world: &dyn BlockWorld, uuid: u128) -> Option<EntityRef> {
    if let Some(player) = world.players().iter().find(|player| player.uuid == uuid) {
        return Some(EntityRef::Player(player.entity_id));
    }
    world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.uuid == uuid && entity.base.is_alive())
        .map(|entity| EntityRef::Stored(entity.id()))
}

/// The owner UUID of the projectile `entity` (vanilla's `VibrationInfo.getProjectileOwner`).
fn projectile_owner_uuid(world: &dyn BlockWorld, entity: EntityRef) -> Option<u128> {
    let EntityRef::Stored(id) = entity else {
        return None;
    };
    match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Projectile(projectile) => projectile.common.owner,
        _ => None,
    }
}

/// A ready-made listener owning a receiver's data and user (`VibrationSystem.Listener`).
///
/// It is the owner's own record field (the sculk block entity's live state, the warden's
/// mob record), so its [`VibrationData`] saves and loads with the owner. The registry only
/// keeps the owner's [`ListenerKey`](super::listener::ListenerKey) and the position it
/// caches; when the owner moves it calls
/// [`GameEventListenerRegistry::move_listener`](super::registry::GameEventListenerRegistry::move_listener).
pub struct VibrationListener<U: VibrationUser> {
    data: VibrationData,
    user: U,
}

impl<U: VibrationUser> VibrationListener<U> {
    /// A listener of `user`.
    pub fn new(user: U) -> Self {
        Self {
            data: VibrationData::new(),
            user,
        }
    }

    /// The vibration data.
    pub fn data(&self) -> &VibrationData {
        &self.data
    }

    /// The vibration data, mutable.
    pub fn data_mut(&mut self) -> &mut VibrationData {
        &mut self.data
    }

    /// The user.
    pub fn user(&self) -> &U {
        &self.user
    }

    /// The user, mutable.
    pub fn user_mut(&mut self) -> &mut U {
        &mut self.user
    }

    /// Ticks the vibration: selects, travels and delivers (`VibrationSystem.Ticker.tick`).
    pub fn tick(&mut self, world: &mut dyn BlockWorld) {
        tick(world, &mut self.data, &mut self.user);
    }
}

impl<U: VibrationUser + 'static> GameEventListener for VibrationListener<U> {
    fn handle(
        &mut self,
        world: &mut dyn BlockWorld,
        event: GameEvent,
        context: &GameEventContext,
        source_position: Vec3,
    ) -> bool {
        handle_event(
            world,
            &mut self.data,
            &mut self.user,
            event,
            context,
            source_position,
        )
    }
}

impl<U: VibrationUser> fmt::Debug for VibrationListener<U> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VibrationListener")
            .field("data", &self.data)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::flags::UpdateFlags;
    use crate::world::game_event::events::SourceFlags;
    use crate::world::memory::MemoryWorld;

    fn default_state(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    fn place(world: &mut MemoryWorld, x: i32, y: i32, z: i32, name: &str) {
        let state = default_state(name);
        assert!(world.set_block_default(BlockPos::new(x, y, z), state, UpdateFlags::NONE));
    }

    /// One delivered vibration: event, source, projectile owner and distance.
    type Received = (GameEvent, Option<EntityRef>, Option<EntityRef>, f32);

    /// A recording owner: plain fields, no shared mutable object graph.
    struct TestUser {
        radius: i32,
        source: PositionSource,
        tag: VibrationTag,
        can_receive: bool,
        avoid: bool,
        received: Vec<Received>,
        changed: u32,
        needs_ticking_neighbourhood: bool,
    }

    impl TestUser {
        fn new(source: PositionSource) -> Self {
            Self {
                radius: 16,
                source,
                tag: VibrationTag::Vibrations,
                can_receive: true,
                avoid: false,
                received: Vec::new(),
                changed: 0,
                needs_ticking_neighbourhood: false,
            }
        }
    }

    impl VibrationUser for TestUser {
        fn listener_radius(&self) -> i32 {
            self.radius
        }

        fn position_source(&self) -> PositionSource {
            self.source
        }

        fn can_receive(
            &mut self,
            _world: &mut dyn BlockWorld,
            _pos: BlockPos,
            _event: GameEvent,
            _context: &GameEventContext,
        ) -> bool {
            self.can_receive
        }

        fn on_receive(
            &mut self,
            _world: &mut dyn BlockWorld,
            _pos: BlockPos,
            event: GameEvent,
            source: Option<EntityRef>,
            projectile_owner: Option<EntityRef>,
            distance: f32,
        ) {
            self.received
                .push((event, source, projectile_owner, distance));
        }

        fn listenable_events(&self) -> VibrationTag {
            self.tag
        }

        fn can_trigger_avoid_vibration(&self) -> bool {
            self.avoid
        }

        fn on_data_changed(&mut self, _world: &mut dyn BlockWorld) {
            self.changed += 1;
        }

        fn requires_adjacent_chunks_to_be_ticking(&self) -> bool {
            self.needs_ticking_neighbourhood
        }
    }

    #[test]
    fn travel_time_floors_the_float_distance() {
        assert_eq!(floor_travel_time(0.0), 0);
        assert_eq!(floor_travel_time(5.9), 5);
        assert_eq!(floor_travel_time(6.0), 6);
        assert_eq!(floor_travel_time(15.99), 15);
        assert_eq!(floor_travel_time(-0.5), -1);
    }

    #[test]
    fn redstone_strength_follows_the_vanilla_formula() {
        // Radius 8: power = max(1, 15 - floor(15 / 8 * distance)).
        assert_eq!(redstone_strength_for_distance(0.0, 8), 15);
        assert_eq!(redstone_strength_for_distance(4.0, 8), 8);
        assert_eq!(redstone_strength_for_distance(7.0, 8), 2);
        assert_eq!(redstone_strength_for_distance(8.0, 8), 1);
        assert_eq!(redstone_strength_for_distance(100.0, 8), 1);
        // Radius 16.
        assert_eq!(redstone_strength_for_distance(0.0, 16), 15);
        assert_eq!(redstone_strength_for_distance(8.0, 16), 8);
    }

    #[test]
    fn block_distance_is_euclidean() {
        assert_eq!(
            block_distance(BlockPos::new(0, 0, 0), BlockPos::new(3, 4, 0)),
            5.0
        );
        assert_eq!(
            block_distance(BlockPos::new(-1, -2, -3), BlockPos::new(-1, -2, -3)),
            0.0
        );
    }

    #[test]
    fn distance_is_the_float_of_the_euclidean_distance() {
        let info = VibrationInfo::new(
            GameEvent::STEP,
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(3.0, 4.0, 0.0),
            None,
            None,
        );
        assert_eq!(info.distance, 5.0);
    }

    #[test]
    fn selector_keeps_the_closest_then_the_highest_frequency() {
        let mut selector = VibrationSelector::new();
        let at = |event, distance, pos: Vec3| VibrationInfo {
            event,
            distance,
            pos,
            source: None,
            projectile_owner: None,
        };
        // The first candidate is always kept.
        selector.add_candidate(at(GameEvent::STEP, 10.0, Vec3::ZERO), 0);
        assert_eq!(selector.current().unwrap().0.event, GameEvent::STEP);
        // Same tick, nearer: replaces.
        selector.add_candidate(at(GameEvent::SWIM, 4.0, Vec3::ZERO), 0);
        assert_eq!(selector.current().unwrap().0.event, GameEvent::SWIM);
        // Same tick, farther: does not.
        selector.add_candidate(at(GameEvent::EXPLODE, 9.0, Vec3::ZERO), 0);
        assert_eq!(selector.current().unwrap().0.event, GameEvent::SWIM);
        // Same tick, same distance, higher frequency: replaces.
        selector.add_candidate(at(GameEvent::EXPLODE, 4.0, Vec3::ZERO), 0);
        assert_eq!(selector.current().unwrap().0.event, GameEvent::EXPLODE);
        // Another tick never replaces.
        selector.add_candidate(at(GameEvent::STEP, 1.0, Vec3::ZERO), 1);
        assert_eq!(selector.current().unwrap().0.event, GameEvent::EXPLODE);
        assert_eq!(selector.current().unwrap().1, 0);

        // Chosen only once the tick is in the past.
        assert!(selector.chosen_candidate(0).is_none());
        assert_eq!(
            selector.chosen_candidate(1).unwrap().event,
            GameEvent::EXPLODE
        );
        selector.start_over();
        assert!(selector.current().is_none());
    }

    #[test]
    fn acceptance_follows_tags_and_flags() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let user = TestUser::new(PositionSource::Block(BlockPos::new(0, 0, 0)));
        assert!(user.is_valid_vibration(GameEvent::STEP, &GameEventContext::default()));
        assert!(!user.is_valid_vibration(GameEvent::SHRIEK, &GameEventContext::default()));

        let source = EntityRef::Stored(1);
        let spectator = SourceFlags {
            spectator: true,
            ..SourceFlags::default()
        };
        assert!(!user.is_valid_vibration(
            GameEvent::STEP,
            &GameEventContext::of(source).with_flags(spectator)
        ));
        let sneaking = SourceFlags {
            stepping_carefully: true,
            ..SourceFlags::default()
        };
        assert!(!user.is_valid_vibration(
            GameEvent::STEP,
            &GameEventContext::of(source).with_flags(sneaking)
        ));
        // Not an ignore tag: sneaking does not matter.
        assert!(user.is_valid_vibration(
            GameEvent::EXPLODE,
            &GameEventContext::of(source).with_flags(sneaking)
        ));
        let dampening = SourceFlags {
            dampens_vibrations: true,
            ..SourceFlags::default()
        };
        assert!(!user.is_valid_vibration(
            GameEvent::STEP,
            &GameEventContext::of(source).with_flags(dampening)
        ));

        // The affected state rule: wool damps, stone does not.
        assert!(!user.is_valid_vibration(
            GameEvent::STEP,
            &GameEventContext::of_state(default_state("minecraft:white_wool"))
        ));
        assert!(user.is_valid_vibration(
            GameEvent::STEP,
            &GameEventContext::of_state(default_state("minecraft:stone"))
        ));

        // A warden-style tag hears the shriek.
        let mut warden = TestUser::new(PositionSource::Block(BlockPos::new(0, 0, 0)));
        warden.tag = VibrationTag::WardenCanListen;
        assert!(warden.is_valid_vibration(GameEvent::SHRIEK, &GameEventContext::default()));
    }

    /// A sneaking player's avoided step vibration fires `avoid_vibration` for them when
    /// the receiver can trigger it (a sculk sensor), and the vibration is invalid.
    #[test]
    fn a_sneaking_players_avoided_vibration_fires_its_trigger() {
        let mut world = MemoryWorld::new();
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        let mut user = TestUser::new(PositionSource::Block(BlockPos::new(3, 0, 0)));
        user.avoid = true;
        let mut data = VibrationData::new();
        let source = EntityRef::Player(9);
        let flags = SourceFlags {
            stepping_carefully: true,
            ..SourceFlags::default()
        };
        let handled = handle_event(
            &mut world,
            &mut data,
            &mut user,
            GameEvent::STEP,
            &GameEventContext::of(source).with_flags(flags),
            Vec3::new(0.5, 0.5, 0.5),
        );
        assert!(!handled);
        let log = awards.log.lock().unwrap().clone();
        assert!(
            log.iter()
                .any(|line| line == "trigger:9:minecraft:avoid_vibration"),
            "{log:?}"
        );
    }

    #[test]
    fn handle_event_schedules_a_candidate_once() {
        let mut world = MemoryWorld::new();
        world.set_game_time(7);
        let mut user = TestUser::new(PositionSource::Block(BlockPos::new(3, 0, 0)));
        let mut data = VibrationData::new();
        assert!(handle_event(
            &mut world,
            &mut data,
            &mut user,
            GameEvent::STEP,
            &GameEventContext::default(),
            Vec3::new(0.5, 0.5, 0.5)
        ));
        let (info, tick) = data.selector().current().unwrap();
        assert_eq!(tick, 7);
        assert_eq!(info.distance, 3.0);
        // A signal in flight refuses another.
        data.set_current(Some(info.clone()));
        assert!(!handle_event(
            &mut world,
            &mut data,
            &mut user,
            GameEvent::SWIM,
            &GameEventContext::default(),
            Vec3::new(0.5, 0.5, 0.5)
        ));
    }

    #[test]
    fn handle_event_respects_can_receive() {
        let mut world = MemoryWorld::new();
        let mut user = TestUser::new(PositionSource::Block(BlockPos::new(3, 0, 0)));
        user.can_receive = false;
        let mut data = VibrationData::new();
        assert!(!handle_event(
            &mut world,
            &mut data,
            &mut user,
            GameEvent::STEP,
            &GameEventContext::default(),
            Vec3::new(0.5, 0.5, 0.5)
        ));
        assert!(data.selector().current().is_none());
    }

    #[test]
    fn tick_travels_and_delivers() {
        let mut world = MemoryWorld::new();
        world.set_game_time(0);
        let mut user = TestUser::new(PositionSource::Block(BlockPos::new(3, 0, 0)));
        let mut data = VibrationData::new();
        assert!(handle_event(
            &mut world,
            &mut data,
            &mut user,
            GameEvent::STEP,
            &GameEventContext::default(),
            Vec3::new(0.5, 0.5, 0.5)
        ));
        // The candidate is from tick 0 and only chosen at tick 1.
        tick(&mut world, &mut data, &mut user);
        assert!(data.current().is_none());
        world.set_game_time(1);
        tick(&mut world, &mut data, &mut user);
        // Distance 3: travel time 3, sent as a particle.
        assert_eq!(data.travel_time(), 2);
        assert_eq!(
            world.context_ref().vibration_particles,
            [VibrationParticle {
                pos: Vec3::new(0.5, 0.5, 0.5),
                destination: PositionSource::Block(BlockPos::new(3, 0, 0)),
                arrival_ticks: 3,
            }]
        );
        for _ in 0..2 {
            tick(&mut world, &mut data, &mut user);
        }
        assert!(data.current().is_none());
        assert_eq!(user.received.len(), 1);
        let (event, source, owner, distance) = user.received[0];
        assert_eq!(event, GameEvent::STEP);
        assert_eq!(source, None);
        assert_eq!(owner, None);
        assert_eq!(distance, 3.0);
    }

    #[test]
    fn wool_occludes_but_glass_does_not() {
        let mut world = MemoryWorld::new();
        let origin = Vec3::new(0.5, 0.5, 0.5);
        let destination = Vec3::new(5.5, 0.5, 0.5);
        assert!(!is_occluded(&world, origin, destination));

        place(&mut world, 2, 0, 0, "minecraft:glass");
        assert!(!is_occluded(&world, origin, destination));

        place(&mut world, 2, 0, 0, "minecraft:white_wool");
        assert!(is_occluded(&world, origin, destination));

        // One gap in the line lets the vibration through at that nudge direction.
        place(&mut world, 2, 0, 0, "minecraft:air");
        assert!(!is_occluded(&world, origin, destination));
    }

    #[test]
    fn occlusion_only_cares_about_the_line() {
        let mut world = MemoryWorld::new();
        place(&mut world, 2, 3, 0, "minecraft:white_wool");
        assert!(!is_occluded(
            &world,
            Vec3::new(0.5, 0.5, 0.5),
            Vec3::new(5.5, 0.5, 0.5)
        ));
    }

    #[test]
    fn data_round_trips_through_nbt() {
        let info = VibrationInfo {
            event: GameEvent::ENTITY_DIE,
            distance: 7.25,
            pos: Vec3::new(1.5, 2.5, -3.5),
            source: Some(0x1234_5678_9abc_def0_1122_3344_5566_7788),
            projectile_owner: Some(1),
        };
        let mut data = VibrationData::new();
        data.set_current(Some(info.clone()));
        data.set_travel_time(4);
        data.selector_mut().add_candidate(info.clone(), 11);
        let encoded = data.encode();
        let decoded = VibrationData::decode(&encoded);
        assert_eq!(decoded.travel_time(), 4);
        assert_eq!(decoded.current(), Some(&info));
        assert_eq!(decoded.selector().current().unwrap().0, &info);
        assert_eq!(decoded.selector().current().unwrap().1, 11);
        assert!(decoded.should_reload_particle());
        // The data sits under the "listener" key of a block entity.
        let block_entity = Compound::new().with(NBT_TAG_KEY, encoded);
        assert!(block_entity.compound(NBT_TAG_KEY).is_some());

        // Unknown or out-of-range event names are dropped.
        let bad = Compound::new().with(
            "event",
            Compound::new()
                .with("game_event", "minecraft:nope")
                .with("distance", 1.0f32)
                .with(
                    "pos",
                    Tag::List(vec![Tag::Double(0.0), Tag::Double(0.0), Tag::Double(0.0)]),
                ),
        );
        assert!(VibrationData::decode(&bad).current().is_none());
    }

    #[test]
    fn listener_handles_through_its_user() {
        let user = TestUser::new(PositionSource::Block(BlockPos::new(3, 0, 0)));
        let mut listener = VibrationListener::new(user);
        let mut world = MemoryWorld::new();
        assert!(listener.handle(
            &mut world,
            GameEvent::STEP,
            &GameEventContext::default(),
            Vec3::new(0.5, 0.5, 0.5)
        ));
        assert_eq!(listener.user().received.len(), 0);
        assert!(listener.data().selector().current().is_some());
        assert!(format!("{listener:?}").contains("VibrationListener"));
    }

    /// The occlusion ray starts the official `1.0E-5F` off the block centre, a float
    /// widened to double, not the plain double `1.0e-5`.
    #[test]
    fn the_occlusion_nudge_is_the_widened_single_precision_constant() {
        assert_eq!(OCCLUSION_NUDGE, f64::from(1.0e-5_f32));
    }

    /// A signal already in flight with `travel_time` ticks left.
    fn in_flight(travel_time: i32) -> VibrationData {
        let mut data = VibrationData::new();
        data.set_current(Some(VibrationInfo::new(
            GameEvent::STEP,
            Vec3::new(0.5, 0.5, 0.5),
            Vec3::new(3.0, 0.0, 0.0),
            None,
            None,
        )));
        data.set_travel_time(travel_time);
        data
    }

    #[test]
    fn tick_reports_a_change_by_travel_or_by_the_delivery_result() {
        let mut world = MemoryWorld::new();
        let mut user = TestUser::new(PositionSource::Block(BlockPos::new(3, 0, 0)));
        // Still travelling: a change, nothing delivered.
        tick(&mut world, &mut in_flight(2), &mut user);
        assert_eq!((user.changed, user.received.len()), (1, 0));
        // Arriving, but the delivery is refused: no change although it was travelling.
        user.needs_ticking_neighbourhood = true;
        world.set_ticking(plank_types::ChunkPos::new(0, 0), false);
        let mut data = in_flight(1);
        tick(&mut world, &mut data, &mut user);
        assert_eq!((user.changed, user.received.len()), (1, 0));
        assert!(data.current().is_some());
        // Already arrived and now deliverable: a change.
        world.set_ticking(plank_types::ChunkPos::new(0, 0), true);
        tick(&mut world, &mut data, &mut user);
        assert_eq!((user.changed, user.received.len()), (2, 1));
        assert!(data.current().is_none());
    }

    #[test]
    fn a_reloaded_particle_leaves_with_the_ticks_left_before_this_one() {
        let mut world = MemoryWorld::new();
        let mut user = TestUser::new(PositionSource::Block(BlockPos::new(3, 0, 0)));
        let mut data = in_flight(3);
        data.set_reload_particle(true);
        tick(&mut world, &mut data, &mut user);
        assert_eq!(data.travel_time(), 2);
        assert_eq!(world.context_ref().vibration_particles[0].arrival_ticks, 3);
    }
}
