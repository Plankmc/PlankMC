//! The player entity tracker (M4 design D9-D11): each placed player's [`Tracked`] state
//! (vanilla's `ServerEntity` plus `seenBy`), its synched data, the viewer update, the change
//! pass (`ServerEntity.sendChanges` with Paper patch 0031) and the player's entity tick.
//!
//! Split out of `tracking.rs` mechanically in M10 W0 (design D45): no behaviour changed. PL
//! (W2) owns it.

#[allow(
    clippy::wildcard_imports,
    reason = "a part of the tracker split out mechanically: it sees the whole module"
)]
use super::*;
use crate::game::chunks::ChunkManager;
use plank_protocol::packets::play::SetPassengers;
use plank_types::TextComponent;

// =============================================================================================
// Synched data and attributes
// =============================================================================================

/// The synched living values the tracker sends (M10 D33): health (9), absorption (17), air
/// (1), frozen ticks (7) and the on-fire flag (shared flags bit 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::game) struct LivingData {
    /// Arrows stuck in the player (index 12, M10b B16).
    pub arrow_count: i32,
    /// Bee stingers in the player (index 13).
    pub stinger_count: i32,
    /// Health.
    pub health: f32,
    /// Absorption.
    pub absorption: f32,
    /// Air supply.
    pub air: i32,
    /// Frozen ticks.
    pub ticks_frozen: i32,
    /// Burning.
    pub on_fire: bool,
    /// Invisible (the effect, shared flags bit 5).
    pub invisible: bool,
    /// Glowing (the effect, shared flags bit 6).
    pub glowing: bool,
    /// Experience score (index 18, `Player.DATA_SCORE_ID`).
    pub score: i32,
}

/// `Entity.DATA_CUSTOM_NAME`, `DATA_CUSTOM_NAME_VISIBLE`, `DATA_SILENT`, `DATA_NO_GRAVITY`.
const CUSTOM_NAME: u8 = 2;
const CUSTOM_NAME_VISIBLE: u8 = 3;
const SILENT: u8 = 4;
const NO_GRAVITY: u8 = 5;
/// `Entity.DATA_TICKS_FROZEN` (int).
const TICKS_FROZEN: u8 = 7;
/// `LivingEntity.DATA_ARROW_COUNT_ID` (int, M10b B16).
const ARROW_COUNT: u8 = 12;
/// `LivingEntity.DATA_STINGER_COUNT_ID` (int).
const STINGER_COUNT: u8 = 13;
/// Shared flags bit of burning (`Entity.FLAG_ONFIRE` = 0).
const FLAG_ON_FIRE: u8 = 1;
/// Shared flags bit of invisibility (`Entity.FLAG_INVISIBLE` = 5).
const FLAG_INVISIBLE: u8 = 1 << 5;
/// Shared flags bit of glowing (`Entity.FLAG_GLOWING` = 6).
const FLAG_GLOWING: u8 = 1 << 6;
/// Shared flags bit of gliding (`Entity.FLAG_FALL_FLYING` = 7, M10b B31).
const FLAG_FALL_FLYING: u8 = 1 << 7;
/// Shared flags bit of swimming (`Entity.FLAG_SWIMMING` = 4).
const FLAG_SWIMMING: u8 = 1 << 4;
/// Living flags bit of Riptide's spin (M10b B36).
const SPIN_FLAG: u8 = plank_game::interaction::shoot::SPIN_FLAG;

/// The synched data values of a player that Plank changes (every other index keeps its
/// default and is never sent).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct AvatarData {
    /// `CustomName` (index 2), its visibility, `Silent` and `NoGravity` (3 to 5).
    pub(super) custom_name: Option<TextComponent>,
    pub(super) custom_name_visible: bool,
    pub(super) silent: bool,
    pub(super) no_gravity: bool,
    /// Index 0: shared flags.
    pub(super) flags: u8,
    /// Index 1: air supply (M10 D33).
    pub(super) air: i32,
    /// Index 6: pose id.
    pub(super) pose: i32,
    /// Index 7: frozen ticks (M10 D33).
    pub(super) ticks_frozen: i32,
    /// Index 9: health.
    pub(super) health: f32,
    /// Index 12: stuck arrows (M10b B16).
    pub(super) arrow_count: i32,
    /// Index 13: bee stingers.
    pub(super) stinger_count: i32,
    /// Index 14: the bed the player sleeps in.
    pub(super) sleeping_pos: Option<BlockPos>,
    /// Index 15: main hand (0 left, 1 right).
    pub(super) main_hand: i32,
    /// Index 16: displayed skin parts.
    pub(super) skin_parts: u8,
    /// Index 17: absorption (M10 D33).
    pub(super) absorption: f32,
    /// Index 18: experience score (`Player.DATA_SCORE_ID`).
    pub(super) score: i32,
    /// Index 19: the left shoulder parrot's variant (M11d PR).
    pub(super) shoulder_left: Option<u32>,
    /// Index 20: the right shoulder parrot's variant (M11d PR).
    pub(super) shoulder_right: Option<u32>,
}

impl AvatarData {
    /// The defaults of `defineSynchedData` (health 1.0, right-handed, standing).
    pub(super) const DEFAULT: Self = Self {
        custom_name: None,
        custom_name_visible: false,
        silent: false,
        no_gravity: false,
        flags: 0,
        air: 300,
        pose: pose::STANDING,
        ticks_frozen: 0,
        health: 1.0,
        arrow_count: 0,
        stinger_count: 0,
        sleeping_pos: None,
        main_hand: 1,
        skin_parts: 0,
        absorption: 0.0,
        score: 0,
        shoulder_left: None,
        shoulder_right: None,
    };

    /// The indices this model covers, ascending (vanilla's packing order).
    pub(super) const INDICES: [u8; 18] = [
        player_data::SHARED_FLAGS,
        player_data::AIR_SUPPLY,
        CUSTOM_NAME,
        CUSTOM_NAME_VISIBLE,
        SILENT,
        NO_GRAVITY,
        player_data::POSE,
        TICKS_FROZEN,
        player_data::HEALTH,
        ARROW_COUNT,
        STINGER_COUNT,
        player_data::SLEEPING_POS,
        player_data::MAIN_HAND,
        player_data::SKIN_PARTS,
        player_data::ABSORPTION,
        player_data::SCORE,
        player_data::SHOULDER_PARROT_LEFT,
        player_data::SHOULDER_PARROT_RIGHT,
    ];

    pub(super) fn value(&self, index: u8) -> EntityDataValue {
        match index {
            player_data::SHARED_FLAGS => EntityDataValue::Byte(self.flags),
            player_data::AIR_SUPPLY => EntityDataValue::Int(self.air),
            CUSTOM_NAME => EntityDataValue::OptionalComponent(self.custom_name.clone()),
            CUSTOM_NAME_VISIBLE => EntityDataValue::Boolean(self.custom_name_visible),
            SILENT => EntityDataValue::Boolean(self.silent),
            NO_GRAVITY => EntityDataValue::Boolean(self.no_gravity),
            player_data::POSE => EntityDataValue::Pose(self.pose),
            TICKS_FROZEN => EntityDataValue::Int(self.ticks_frozen),
            player_data::HEALTH => EntityDataValue::Float(self.health),
            ARROW_COUNT => EntityDataValue::Int(self.arrow_count),
            STINGER_COUNT => EntityDataValue::Int(self.stinger_count),
            player_data::SLEEPING_POS => EntityDataValue::OptionalBlockPos(self.sleeping_pos),
            player_data::MAIN_HAND => EntityDataValue::humanoid_arm(self.main_hand),
            player_data::ABSORPTION => EntityDataValue::Float(self.absorption),
            player_data::SCORE => EntityDataValue::Int(self.score),
            player_data::SHOULDER_PARROT_LEFT => {
                EntityDataValue::OptionalUnsignedInt(self.shoulder_left)
            }
            player_data::SHOULDER_PARROT_RIGHT => {
                EntityDataValue::OptionalUnsignedInt(self.shoulder_right)
            }
            _ => EntityDataValue::Byte(self.skin_parts),
        }
    }

    pub(super) fn item(&self, index: u8) -> EntityDataItem {
        EntityDataItem {
            index,
            value: self.value(index),
        }
    }

    /// `SynchedEntityData.getNonDefaultValues`.
    pub(super) fn non_default(&self) -> Vec<EntityDataItem> {
        Self::INDICES
            .into_iter()
            .filter(|&index| self.value(index) != Self::DEFAULT.value(index))
            .map(|index| self.item(index))
            .collect()
    }
}

/// `SynchedEntityData` for [`AvatarData`]: values plus a dirty bit per index.
#[derive(Debug, Clone)]
pub(super) struct SynchedData {
    pub(super) values: AvatarData,
    pub(super) dirty: u32,
}

impl SynchedData {
    /// The values a player is placed with. Vanilla sets them while the player loads, so the
    /// non-default ones start dirty and the first change pass sends them to viewers and self.
    pub(super) fn placed(player: &Player) -> Self {
        let living = player.living_data();
        let entity = player.flags();
        let values = AvatarData {
            custom_name: entity.custom_name.clone(),
            custom_name_visible: entity.custom_name_visible,
            silent: entity.silent,
            no_gravity: entity.no_gravity,
            flags: (u8::from(living.on_fire) * FLAG_ON_FIRE)
                | (u8::from(player.sprinting_kept()) * FLAG_SPRINTING)
                | (u8::from(living.invisible) * FLAG_INVISIBLE)
                | (u8::from(living.glowing) * FLAG_GLOWING),
            air: living.air,
            ticks_frozen: living.ticks_frozen,
            health: living.health,
            arrow_count: living.arrow_count,
            stinger_count: living.stinger_count,
            absorption: living.absorption,
            score: living.score,
            // A player restored while sleeping starts with its pose and bed position set,
            // so the pairing data carries them (vanilla's synched data does too).
            pose: player.pose().id(),
            sleeping_pos: player.sleeping().map(|sleep| sleep.pos),
            main_hand: player.main_hand(),
            skin_parts: player.skin_parts(),
            shoulder_left: plank_game::entity::mob::shoulder::ShoulderData::parrot_variant(
                &player.shoulders().left,
            ),
            shoulder_right: plank_game::entity::mob::shoulder::ShoulderData::parrot_variant(
                &player.shoulders().right,
            ),
        };
        let dirty = values
            .non_default()
            .iter()
            .fold(0, |mask, item| mask | 1 << item.index);
        Self { values, dirty }
    }

    pub(super) fn is_dirty(&self) -> bool {
        self.dirty != 0
    }

    /// `SynchedEntityData.set`: marks the index dirty only when the value changes.
    pub(super) fn set(&mut self, index: u8, update: impl FnOnce(&mut AvatarData)) {
        let before = self.values.value(index);
        update(&mut self.values);
        if self.values.value(index) != before {
            self.dirty |= 1 << index;
        }
    }

    pub(super) fn set_flag(&mut self, flag: u8, on: bool) {
        self.set(player_data::SHARED_FLAGS, |v| {
            if on {
                v.flags |= flag;
            } else {
                v.flags &= !flag;
            }
        });
    }

    /// `SynchedEntityData.packDirty`: the dirty values in index order, clearing them.
    pub(super) fn pack_dirty(&mut self) -> Option<Vec<EntityDataItem>> {
        if self.dirty == 0 {
            return None;
        }
        let items = AvatarData::INDICES
            .into_iter()
            .filter(|&index| self.dirty & (1 << index) != 0)
            .map(|index| self.values.item(index))
            .collect();
        self.dirty = 0;
        Some(items)
    }
}

// =============================================================================================
// Tracker state
// =============================================================================================

/// The tracker of one player entity: vanilla's `ServerEntity` and `seenBy`.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent tracker flags of vanilla's `ServerEntity`"
)]
pub(super) struct Tracked {
    pub(super) entity_id: i32,
    pub(super) uuid: Uuid,
    /// The viewers (`seenBy`).
    pub(super) seen_by: BTreeSet<ConnectionId>,
    /// `positionCodec` base: the last position sent.
    pub(super) base: Vec3,
    pub(super) last_yaw: i8,
    pub(super) last_pitch: i8,
    pub(super) last_head_yaw: i8,
    /// `yHeadRot`: set to the yaw by every entity tick (`Player.aiStep`), so it lags one tick.
    pub(super) head_yaw: f32,
    pub(super) was_on_ground: bool,
    /// `wasRiding`: the last update ran as a passenger, so the first update after
    /// dismounting is a full position sync (tracking review 6).
    pub(super) was_riding: bool,
    pub(super) tick_count: u32,
    pub(super) teleport_delay: u32,
    /// `SteppedInterpolationTracker.ticksSinceLastStep` (starts at -1).
    pub(super) ticks_since_last_step: i32,
    /// Paper patch 0031: a viewer was added since the last change pass.
    pub(super) force_resync: bool,
    pub(super) data: SynchedData,
    /// `trackedDataValues`: the non-default values as of the last data sync (pairing uses it).
    pub(super) pairing_values: Vec<EntityDataItem>,
    pub(super) attributes: Attributes,
    /// The effects' synched values (indices 10 and 11), as last set, for pairing.
    pub(super) effect_data: BTreeMap<u8, EntityDataValue>,
    /// The effects' values not sent yet.
    pub(super) effect_dirty: BTreeMap<u8, EntityDataValue>,
    pub(super) swing: SwingState,
    /// `Entity.firstTick`: until the first entity tick ends, no waypoint connection is made.
    pub(super) first_tick: bool,
    /// `lastSentMovement`: the motion last sent by the `hasImpulse` sync (M10 D37).
    pub(super) last_motion: Vec3,
    /// The synched data went out before the entity phase this tick
    /// ([`Tracking::sync_players_before_phase`]): the change pass still runs.
    pub(super) data_sent_early: bool,
    /// The position at the last waypoint relay: vanilla relays on every
    /// `setPosRaw`, Plank once per tracking pass for a changed position (a move the
    /// client packet path already relayed re-relays nothing: the connection state
    /// suppresses the duplicate).
    pub(super) waypoint_pos: Vec3,
    /// The spectator state at the last waypoint relay: vanilla re-evaluates
    /// a player's links on every `setPosRaw` (every connection tick), so a
    /// spectator toggle untracks it while it stands still; Plank relays on
    /// a move or on this changing.
    pub(super) waypoint_spectator: bool,
}

impl Tracked {
    /// `ServerEntity`'s constructor and `ChunkMap.addEntity` for a placed player.
    pub(super) fn new(player: &Player) -> Self {
        let data = SynchedData::placed(player);
        let pairing_values = data.values.non_default();
        Self {
            entity_id: player.entity_id(),
            uuid: player.uuid(),
            seen_by: BTreeSet::new(),
            base: player.pos(),
            last_yaw: pack_degrees(player.yaw()),
            last_pitch: pack_degrees(player.pitch()),
            last_head_yaw: pack_degrees(player.yaw()),
            head_yaw: player.yaw(),
            was_on_ground: player.on_ground(),
            was_riding: false,
            tick_count: 0,
            teleport_delay: 0,
            ticks_since_last_step: -1,
            force_resync: false,
            // A fresh vanilla player is made with no motion (Plank's body starts at the
            // resting motion, which the first travel reaches anyway).
            last_motion: Vec3::ZERO,
            data_sent_early: false,
            data,
            pairing_values,
            // The instances live in the player's attribute map (`attributes.rs`).
            attributes: Attributes::default(),
            effect_data: BTreeMap::new(),
            effect_dirty: BTreeMap::new(),
            swing: SwingState::default(),
            first_tick: true,
            waypoint_pos: player.pos(),
            waypoint_spectator: player.is_spectator(),
        }
    }

    /// `ServerEntity.sendPairingData` as one bundle; `add_entity` carries the current
    /// position (Paper patch 0031).
    pub(super) fn pairing_bundle(
        &self,
        player: &Player,
        vehicle_passengers: &rustc_hash::FxHashMap<i32, Vec<i32>>,
    ) -> Vec<Bytes> {
        let pos = player.pos();
        let mut packets = Vec::with_capacity(6);
        packets.extend(encode(&BundleDelimiter));
        packets.extend(encode(&AddEntity {
            entity_id: VarInt(self.entity_id),
            uuid: self.uuid,
            entity_type: VarInt(player_entity_type()),
            x: pos.x,
            y: pos.y,
            z: pos.z,
            velocity: LpVec3::ZERO,
            pitch: self.last_pitch,
            yaw: self.last_yaw,
            head_yaw: self.last_head_yaw,
            data: VarInt(0),
        }));
        let mut values = self.pairing_values.clone();
        // The effects' values when not at their defaults (an empty list, not ambient).
        for (&index, value) in &self.effect_data {
            let default = match value {
                EntityDataValue::Particles(list) => list.is_empty(),
                EntityDataValue::Boolean(on) => !on,
                // The living flags (index 8, FO): 0 is the default.
                EntityDataValue::Byte(flags) => *flags == 0,
                _ => false,
            };
            if !default {
                values.push(EntityDataItem {
                    index,
                    value: value.clone(),
                });
            }
        }
        values.sort_by_key(|item| item.index);
        if !values.is_empty() {
            packets.extend(encode(&SetEntityData {
                entity_id: VarInt(self.entity_id),
                items: values,
            }));
        }
        // A fresh player has no instances before its first tick: no `update_attributes`.
        let snapshots = attributes::pairing(&player.living().attributes);
        if !snapshots.is_empty() {
            packets.extend(encode(&UpdateAttributes {
                entity_id: VarInt(self.entity_id),
                attributes: snapshots,
            }));
        }
        // `sendPairingData`: the equipment after the attributes (M7 D24).
        if let Some(equipment) = crate::game::inventory::equipment::pairing_packet(player) {
            packets.extend(encode(&equipment));
        }
        // Tracking review 2: a riding player's pairing names its vehicle with the
        // vehicle's full passenger list (`sendPairingData` builds the packet from the
        // vehicle), so a viewer that learns of the rider and the vehicle in the same
        // tick sees every rider seated (the vehicle's own `set_passengers` may have
        // arrived before the rider existed).
        if let Some(vehicle) = player.vehicle() {
            let passengers = vehicle_passengers
                .get(&vehicle)
                .cloned()
                .unwrap_or_else(|| vec![self.entity_id]);
            if let Some(bytes) = encode(&SetPassengers {
                vehicle: VarInt(vehicle),
                passengers: passengers.into_iter().map(VarInt).collect(),
            }) {
                packets.push(bytes);
            }
        }
        packets.extend(encode(&BundleDelimiter));
        packets
    }
}

/// `minecraft:entity_type` id of `minecraft:player`.
pub(super) fn player_entity_type() -> i32 {
    pub(super) static ID: OnceLock<i32> = OnceLock::new();
    *ID.get_or_init(|| {
        static_registry("minecraft:entity_type")
            .and_then(|registry| registry.id_of("minecraft:player"))
            .and_then(|id| i32::try_from(id).ok())
            .unwrap_or_else(|| panic!("minecraft:player is in the generated registry"))
    })
}

impl Tracking {
    /// `ServerPlayer.updateOptions` stores skin parts and main hand in synched data when the
    /// client information arrives; Plank copies them at the next tracker tick, before anything
    /// reads them.
    pub(super) fn sync_client_options(
        &mut self,
        connection: ConnectionId,
        players: &FxHashMap<ConnectionId, Player>,
    ) {
        let (Some(player), Some(tracked)) =
            (players.get(&connection), self.tracked.get_mut(&connection))
        else {
            return;
        };
        let (skin_parts, main_hand) = (player.skin_parts(), player.main_hand());
        tracked
            .data
            .set(player_data::SKIN_PARTS, |v| v.skin_parts = skin_parts);
        tracked
            .data
            .set(player_data::MAIN_HAND, |v| v.main_hand = main_hand);
    }

    /// `moonrise$tick`: pairs new viewers and unpairs the ones that no longer see the player.
    pub(super) fn update_viewers(
        &mut self,
        connection: ConnectionId,
        order: &[(i32, ConnectionId)],
        players: &mut FxHashMap<ConnectionId, Player>,
        vehicle_passengers: &rustc_hash::FxHashMap<i32, Vec<i32>>,
    ) {
        let (Some(entity), Some(tracked)) =
            (players.get(&connection), self.tracked.get_mut(&connection))
        else {
            return;
        };
        let mut added = Vec::new();
        let mut removed = Vec::new();
        for &(_, viewer) in order {
            let Some(viewer_player) = players.get(&viewer) else {
                continue;
            };
            let visible = can_see(
                viewer_player,
                entity,
                self.broadcast_range_percentage,
                self.server_view_distance,
            );
            let seen = tracked.seen_by.contains(&viewer);
            if visible && !seen {
                added.push(viewer);
            } else if !visible && seen {
                removed.push(viewer);
            }
        }
        let bundle = if added.is_empty() {
            Vec::new()
        } else {
            tracked.pairing_bundle(entity, vehicle_passengers)
        };
        for viewer in added {
            tracked.seen_by.insert(viewer);
            tracked.force_resync = true;
            for packet in &bundle {
                send_to(players, viewer, packet);
            }
        }
        if !removed.is_empty()
            && let Some(bytes) = encode(&RemoveEntities::single(tracked.entity_id))
        {
            for viewer in removed {
                tracked.seen_by.remove(&viewer);
                send_to(players, viewer, &bytes);
            }
        }
    }

    /// `ServerEntity.sendChanges` (non-passenger path) with Paper patch 0031.
    #[allow(clippy::too_many_lines)] // one vanilla method, kept in its order
    pub(super) fn send_changes(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let (Some(entity), Some(tracked)) =
            (players.get(&connection), self.tracked.get_mut(&connection))
        else {
            return;
        };
        let current = entity.pos();
        let (yaw, pitch, on_ground) = (entity.yaw(), entity.pitch(), entity.on_ground());
        let body = &entity.vitals().body;
        // M10b FX2: an impulse the entity phase set waits for the server-side travel
        // ([`Tracking::send_motion_after_travel`]).
        let impulse = body.sync_motion && body.marks_before_phase.1;
        let motion = body.motion;
        // `Entity.needsSync` as the entity phase found it (`marks_before_phase`'s rule):
        // the pass runs off the update interval, and 26.4 starts the first position step
        // at once.
        let modern = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
        let needs_sync = body.needs_sync_before_phase;

        // `updateTracking`.
        tracked.ticks_since_last_step += 1;
        let gate = tracked.force_resync
            || tracked.tick_count.is_multiple_of(UPDATE_INTERVAL)
            || tracked.data.is_dirty()
            || !tracked.effect_dirty.is_empty()
            || tracked.attributes.initial_due
            || std::mem::take(&mut tracked.data_sent_early)
            || impulse
            || needs_sync;
        let mut outgoing: Vec<Bytes> = Vec::new();
        let mut to_self: Vec<Bytes> = Vec::new();
        if gate {
            let yaw_packed = pack_degrees(yaw);
            let pitch_packed = pack_degrees(pitch);
            let should_send_rotation = (i32::from(yaw_packed) - i32::from(tracked.last_yaw)).abs()
                >= TOLERANCE_LEVEL_ROTATION
                || (i32::from(pitch_packed) - i32::from(tracked.last_pitch)).abs()
                    >= TOLERANCE_LEVEL_ROTATION;
            if entity.vehicle().is_some() {
                // `sendChanges`' passenger branch (tracking review 6): only the rotation
                // goes out; the codec base follows the rider silently, and `wasRiding`
                // forces a full sync on the first update after dismounting. The dirty
                // data below still goes out, as vanilla's branch sends it.
                if should_send_rotation {
                    outgoing.extend(encode(&MoveEntityRot {
                        entity_id: VarInt(tracked.entity_id),
                        on_ground,
                        yaw: yaw_packed,
                        pitch: pitch_packed,
                    }));
                    tracked.last_yaw = yaw_packed;
                    tracked.last_pitch = pitch_packed;
                }
                tracked.base = current;
                tracked.was_riding = true;
            } else {
                tracked.teleport_delay += 1;
                // `getPositionPath` then `clear`.
                let ticks = tracked.ticks_since_last_step;
                tracked.ticks_since_last_step = 0;
                let path = if ticks > 0 {
                    // `SteppedInterpolationTracker.getPositionPath`: `entity.needsSync` is the
                    // start-immediately flag (26.4's wire; 26.3 has no flag).
                    PositionPath::Stepped {
                        steps: vec![PositionStep {
                            position: current,
                            tick_offset: VarInt(ticks),
                        }],
                        start_immediately: modern && needs_sync,
                    }
                } else {
                    PositionPath::Linear(current)
                };
                let delta = Vec3::new(
                    current.x - tracked.base.x,
                    current.y - tracked.base.y,
                    current.z - tracked.base.z,
                );
                let position_changed = delta.x * delta.x + delta.y * delta.y + delta.z * delta.z
                    >= TOLERANCE_LEVEL_POSITION;
                let should_send_position =
                    position_changed || tracked.tick_count.is_multiple_of(FORCED_POS_UPDATE_PERIOD);

                // `createMovePacket`: (packet, has position, has rotation).
                let head_yaw = tracked.head_yaw;
                let sync = |path: PositionPath| EntityPositionSync {
                    entity_id: VarInt(tracked.entity_id),
                    position: path,
                    yaw,
                    pitch,
                    head_yaw,
                    on_ground,
                };
                let mut sent_sync = false;
                let packet: Option<(Option<Bytes>, bool, bool)> = if tracked.force_resync
                    || tracked.was_riding
                    || tracked.teleport_delay > FORCED_TELEPORT_PERIOD
                    || tracked.was_on_ground != on_ground
                {
                    tracked.was_on_ground = on_ground;
                    tracked.teleport_delay = 0;
                    sent_sync = true;
                    Some((encode(&sync(path)), true, true))
                } else if should_send_position {
                    match encode_delta(tracked.base, &path) {
                        None => {
                            sent_sync = true;
                            Some((encode(&sync(path)), true, true))
                        }
                        Some(delta) if should_send_rotation => Some((
                            encode(&MoveEntityPosRot {
                                entity_id: VarInt(tracked.entity_id),
                                delta,
                                yaw: yaw_packed,
                                pitch: pitch_packed,
                                on_ground,
                            }),
                            true,
                            true,
                        )),
                        Some(delta) => Some((
                            encode(&MoveEntityPos {
                                entity_id: VarInt(tracked.entity_id),
                                delta,
                                on_ground,
                            }),
                            true,
                            false,
                        )),
                    }
                } else if should_send_rotation {
                    Some((
                        encode(&MoveEntityRot {
                            entity_id: VarInt(tracked.entity_id),
                            on_ground,
                            yaw: yaw_packed,
                            pitch: pitch_packed,
                        }),
                        false,
                        true,
                    ))
                } else {
                    None
                };

                if let Some((bytes, has_position, has_rotation)) = packet {
                    outgoing.extend(bytes);
                    if has_position {
                        tracked.base = current;
                    }
                    if sent_sync
                        && plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
                    {
                        // Only 26.4's sync carries the head yaw: no `rotate_head` follows there.
                        tracked.last_head_yaw = pack_degrees(head_yaw);
                    }
                    if has_rotation {
                        tracked.last_yaw = yaw_packed;
                        tracked.last_pitch = pitch_packed;
                    }
                }
                // `hasImpulse` (a knockback, M10 D37 amendment), `needsSync` (a bed's zero
                // motion, a load) or a gliding player (tracking review 5: vanilla sends the
                // motion of a fall-flying living entity with every update, and the client's
                // roll and banking read it): the motion to the viewers only, when it moved away
                // from the last one sent this way (or stopped).
                if impulse || needs_sync || entity.is_fall_flying() {
                    let last = tracked.last_motion;
                    let (dx, dy, dz) = (motion.x - last.x, motion.y - last.y, motion.z - last.z);
                    let length = |v: Vec3| v.x * v.x + v.y * v.y + v.z * v.z;
                    if dx * dx + dy * dy + dz * dz > 1.0e-7
                        || (length(motion) <= 0.0 && length(last) > 0.0)
                    {
                        tracked.last_motion = motion;
                        outgoing.extend(encode(&SetEntityMotion {
                            entity_id: VarInt(tracked.entity_id),
                            velocity: LpVec3(motion),
                        }));
                    }
                }
                tracked.was_riding = false;
            }
            // `sendDirtyEntityData`: viewers and self. Before the player's first tick only
            // the instances loaded from its saved file are dirty (a fresh player has none):
            // they go out on their own, and what the first tick changes (the equipment's
            // modifiers, the created instances) in the next pass.
            let synced = players
                .get_mut(&connection)
                .map_or_else(Vec::new, |player| {
                    attributes::take_sync(&mut player.living_mut().attributes)
                });
            tracked.attributes.initial_due = false;
            for bytes in dirty_data(tracked, synced) {
                outgoing.push(bytes.clone());
                to_self.push(bytes);
            }

            let head_packed = pack_degrees(tracked.head_yaw);
            if (i32::from(head_packed) - i32::from(tracked.last_head_yaw)).abs()
                >= TOLERANCE_LEVEL_ROTATION
            {
                outgoing.extend(encode(&RotateHead {
                    entity_id: VarInt(tracked.entity_id),
                    head_yaw: head_packed,
                }));
                tracked.last_head_yaw = head_packed;
            }
            tracked.force_resync = false;
        }
        tracked.tick_count += 1;
        // `hurtMarked` (M10 D26): the server-side motion to viewers and self. The marks the
        // entity phase set (an arrow, an explosion: after Paper's tracker pass) go out after
        // the server-side travel instead (M10b FX2).
        if let Some(player) = players.get_mut(&connection) {
            let body = &mut player.vitals_mut().body;
            let (hurt_before, impulse_before) = body.marks_before_phase;
            if body.sync_motion && !impulse_before {
                body.marks_after_travel.1 = true;
            }
            body.sync_motion = false;
            if body.hurt_marked && !hurt_before {
                body.hurt_marked = false;
                body.marks_after_travel.0 = true;
            }
            body.marks_before_phase = (false, false);
            // `ServerEntity.sendChanges` clears `needsSync` at the end of the pass; the
            // latched copy is the one it read, the live mark may hold a newer one.
            body.needs_sync_before_phase = false;
            if body.hurt_marked {
                body.hurt_marked = false;
                if let Some(bytes) = encode(&SetEntityMotion {
                    entity_id: VarInt(tracked.entity_id),
                    velocity: LpVec3(body.motion),
                }) {
                    outgoing.push(bytes.clone());
                    to_self.push(bytes);
                }
            }
        }

        // Viewers get everything in order; self only the synched data, the attributes and
        // the motion of a hurt.
        let viewers: Vec<ConnectionId> = tracked.seen_by.iter().copied().collect();
        for viewer in viewers {
            for packet in &outgoing {
                send_to(players, viewer, packet);
            }
        }
        for packet in &to_self {
            send_to(players, connection, packet);
        }
    }

    /// The motion marks the entity phase set on the player of `connection`
    /// ([`plank_game::living::tick::PlayerBody::marks_after_travel`]) and the travel's pushes,
    /// sent after its server-side travel as Paper's next tracker pass sends them (M10b FX2):
    /// the impulse's motion to the viewers when it moved away from the last one sent that way,
    /// then the hurt's to the viewers and self.
    pub(in crate::game) fn send_motion_after_travel(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(player) = players.get_mut(&connection) else {
            return;
        };
        let body = &mut player.vitals_mut().body;
        let (hurt, impulse) = std::mem::take(&mut body.marks_after_travel);
        // The travel's pushes between players (`Entity.push`) go out in the same pass.
        let impulse = impulse || std::mem::take(&mut body.sync_motion);
        let motion = body.motion;
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        let entity_id = tracked.entity_id;
        let packet = || {
            encode(&SetEntityMotion {
                entity_id: VarInt(entity_id),
                velocity: LpVec3(motion),
            })
        };
        let mut outgoing: Vec<Bytes> = Vec::new();
        let mut to_self: Vec<Bytes> = Vec::new();
        if impulse {
            let last = tracked.last_motion;
            let (dx, dy, dz) = (motion.x - last.x, motion.y - last.y, motion.z - last.z);
            let length = |v: Vec3| v.x * v.x + v.y * v.y + v.z * v.z;
            if dx * dx + dy * dy + dz * dz > 1.0e-7 || (length(motion) <= 0.0 && length(last) > 0.0)
            {
                outgoing.extend(packet());
                tracked.last_motion = motion;
            }
        }
        if hurt && let Some(bytes) = packet() {
            outgoing.push(bytes.clone());
            to_self.push(bytes);
        }
        let viewers: Vec<ConnectionId> = tracked.seen_by.iter().copied().collect();
        for viewer in viewers {
            for packet in &outgoing {
                send_to(players, viewer, packet);
            }
        }
        for packet in &to_self {
            send_to(players, connection, packet);
        }
    }

    /// Paper's tracker pass runs before the level's entities, so what a player's packets and its
    /// last living tick changed reaches its viewers and itself before what the entity phase
    /// does (a `/damage` health and knockback before an arrow's hit, M10b FX2). For every player
    /// past its first tick, in entity id order, as `sendChanges` orders them: the impulse's
    /// motion to the viewers (when it moved away from the last one sent that way), the dirty
    /// synched data to the viewers and self, then the hurt's motion to the viewers and self.
    /// The marks are consumed; the rest of the change pass (moves, attributes, effects) stays at
    /// the tracker step, which still runs for a player whose data went out here.
    pub(in crate::game) fn sync_players_before_phase(
        &mut self,
        players: &mut FxHashMap<ConnectionId, Player>,
        chunks: &ChunkManager,
    ) {
        let mut order: Vec<(i32, ConnectionId)> = self
            .tracked
            .iter()
            .filter(|(connection, tracked)| {
                players.contains_key(connection) && !tracked.first_tick && !tracked.force_resync
            })
            .map(|(connection, tracked)| (tracked.entity_id, *connection))
            .collect();
        order.sort_unstable();
        for (_, connection) in order {
            self.end_spin_pose(connection, players, chunks);
            let (Some(player), Some(tracked)) = (
                players.get_mut(&connection),
                self.tracked.get_mut(&connection),
            ) else {
                continue;
            };
            let body = &mut player.vitals_mut().body;
            let motion = body.motion;
            let impulse = std::mem::take(&mut body.sync_motion);
            let hurt = std::mem::take(&mut body.hurt_marked);
            let entity_id = tracked.entity_id;
            let motion_packet = || {
                encode(&SetEntityMotion {
                    entity_id: VarInt(entity_id),
                    velocity: LpVec3(motion),
                })
            };
            let mut outgoing: Vec<Bytes> = Vec::new();
            let mut to_self: Vec<Bytes> = Vec::new();
            if impulse {
                let last = tracked.last_motion;
                let (dx, dy, dz) = (motion.x - last.x, motion.y - last.y, motion.z - last.z);
                let length = |v: Vec3| v.x * v.x + v.y * v.y + v.z * v.z;
                if dx * dx + dy * dy + dz * dz > 1.0e-7
                    || (length(motion) <= 0.0 && length(last) > 0.0)
                {
                    outgoing.extend(motion_packet());
                    tracked.last_motion = motion;
                }
            }
            // The values `sendDirtyEntityData` packs: the player's own and the living flags
            // and effect values set since the last pass, in one packet.
            let packed = tracked.data.pack_dirty().filter(|items| !items.is_empty());
            if packed.is_some() {
                tracked.pairing_values = tracked.data.values.non_default();
            }
            let mut items = packed.unwrap_or_default();
            items.extend(
                std::mem::take(&mut tracked.effect_dirty)
                    .into_iter()
                    .map(|(index, value)| EntityDataItem { index, value }),
            );
            if !items.is_empty() {
                items.sort_by_key(|item| item.index);
                tracked.data_sent_early = true;
                if let Some(bytes) = encode(&SetEntityData {
                    entity_id: VarInt(entity_id),
                    items,
                }) {
                    outgoing.push(bytes.clone());
                    to_self.push(bytes);
                }
            }
            if hurt && let Some(bytes) = motion_packet() {
                outgoing.push(bytes.clone());
                to_self.push(bytes);
            }
            let viewers: Vec<ConnectionId> = tracked.seen_by.iter().copied().collect();
            for viewer in viewers {
                for packet in &outgoing {
                    send_to(players, viewer, packet);
                }
            }
            for packet in &to_self {
                send_to(players, connection, packet);
            }
        }
    }

    /// The end of a Riptide spin, before the tracker sends the player's changes: the living
    /// flags (bit 4 cleared by the spin's last tick) and the pose go out in one packet, as
    /// Paper's entity tick sets both before the tracker pass. Other pose changes keep to
    /// [`Self::entity_tick`].
    pub(in crate::game) fn end_spin_pose(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
        chunks: &ChunkManager,
    ) {
        let (Some(player), Some(tracked)) = (
            players.get_mut(&connection),
            self.tracked.get_mut(&connection),
        ) else {
            return;
        };
        if tracked.data.values.pose == pose::SPIN_ATTACK
            && player.living().use_state.flags & SPIN_FLAG == 0
        {
            refresh_pose(tracked, player, chunks);
        }
    }

    /// The entity tick of a player, which vanilla runs after the tracker: head yaw, pose,
    /// swing, and the end of the first tick (attributes and waypoint become available).
    pub(super) fn entity_tick(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
        chunks: &ChunkManager,
    ) {
        let Some(player) = players.get_mut(&connection) else {
            return;
        };
        attributes::player_tick(player);
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        // `baseTick`'s `updateSwimming`: sprinting in water.
        let sprinting = tracked.data.values.flags & FLAG_SPRINTING != 0;
        player.update_swimming(chunks, sprinting);
        tracked.data.set_flag(FLAG_SWIMMING, player.is_swimming());
        // `Player.aiStep`: the head follows the body.
        tracked.head_yaw = player.yaw();
        // `Player.updatePlayerPose`, with the fit checks against the blocks.
        refresh_pose(tracked, player, chunks);
        tracked.swing.tick();
        if !tracked.first_tick {
            return;
        }
        tracked.first_tick = false;
        tracked.attributes.initial_due = true;
        // The player's waypoint reaches the others now (capture line 272).
        let views = self.waypoint_views(players);
        let mut out = Vec::new();
        self.waypoints.update_waypoint(&views, connection, &mut out);
        send_waypoints(players, out);
    }

    /// The synched living values of a player (M10 D33), set at the end of its living tick:
    /// the next tracker pass sends what changed to viewers and self.
    pub(in crate::game) fn sync_living(&mut self, connection: ConnectionId, data: LivingData) {
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        tracked
            .data
            .set(player_data::HEALTH, |v| v.health = data.health);
        tracked
            .data
            .set(player_data::ABSORPTION, |v| v.absorption = data.absorption);
        tracked
            .data
            .set(player_data::AIR_SUPPLY, |v| v.air = data.air);
        tracked
            .data
            .set(TICKS_FROZEN, |v| v.ticks_frozen = data.ticks_frozen);
        tracked
            .data
            .set(ARROW_COUNT, |v| v.arrow_count = data.arrow_count);
        tracked
            .data
            .set(STINGER_COUNT, |v| v.stinger_count = data.stinger_count);
        tracked
            .data
            .set(player_data::SCORE, |v| v.score = data.score);
        tracked.data.set_flag(FLAG_ON_FIRE, data.on_fire);
        tracked.data.set_flag(FLAG_INVISIBLE, data.invisible);
        tracked.data.set_flag(FLAG_GLOWING, data.glowing);
    }

    /// The synched pose (index 6) at a sleep start or wake (`LivingEntity.setPose`): the next
    /// change pass sends it, bundled with the sleeping position when both changed.
    pub(in crate::game) fn sync_pose(&mut self, connection: ConnectionId, pose: i32) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked
                .data
                .set(player_data::POSE, |value| value.pose = pose);
        }
    }

    /// The synched sleeping position (index 14) at a sleep start or wake
    /// (`LivingEntity.setSleepingPos` / `clearSleepingPos`): the next change pass sends it.
    pub(in crate::game) fn sync_sleeping_pos(
        &mut self,
        connection: ConnectionId,
        pos: Option<BlockPos>,
    ) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked
                .data
                .set(player_data::SLEEPING_POS, |value| value.sleeping_pos = pos);
        }
    }

    /// The synched health (index 9) at a health change (`LivingEntity.setHealth`); the
    /// other living values wait for [`Self::sync_living`].
    pub(in crate::game) fn sync_health(&mut self, connection: ConnectionId, health: f32) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.data.set(player_data::HEALTH, |v| v.health = health);
        }
    }

    /// The synched stuck-arrow count (index 12) when an arrow sticks in the player
    /// (`setArrowCount`): it goes out with the hurt's health in the next data sync (M10b FX2).
    pub(in crate::game) fn sync_arrow_count(&mut self, connection: ConnectionId, count: i32) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.data.set(ARROW_COUNT, |v| v.arrow_count = count);
        }
    }

    /// The synched stinger count (index 13) when a bee stings the player
    /// (`setStingerCount`): it goes out with the hurt's health in the next data sync.
    pub(in crate::game) fn sync_stinger_count(&mut self, connection: ConnectionId, count: i32) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.data.set(STINGER_COUNT, |v| v.stinger_count = count);
        }
    }

    /// The effects' shared flags (invisible bit 5, glowing bit 6), recomputed right before
    /// the tracker pass (`updateDirtyEffects`).
    pub(in crate::game) fn sync_effect_flags(
        &mut self,
        connection: ConnectionId,
        invisible: bool,
        glowing: bool,
    ) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.data.set_flag(FLAG_INVISIBLE, invisible);
            tracked.data.set_flag(FLAG_GLOWING, glowing);
        }
    }

    /// The effects' synched values (living indices 10 and 11, EF) set since the last call:
    /// they go out with the next data sync and are kept for pairing.
    pub(in crate::game) fn sync_effect_data(
        &mut self,
        connection: ConnectionId,
        items: Vec<EntityDataItem>,
    ) {
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        for item in items {
            tracked.effect_data.insert(item.index, item.value.clone());
            tracked.effect_dirty.insert(item.index, item.value);
        }
    }

    /// `setSharedFlag(FLAG_FALL_FLYING, on)` of a player (M10b B31): the next tracker pass
    /// sends the flags to viewers and self when they changed.
    pub(in crate::game) fn sync_fall_flying(&mut self, connection: ConnectionId, on: bool) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.data.set_flag(FLAG_FALL_FLYING, on);
        }
    }

    /// The shoulder parrots' synched variants (indices 19 and 20, M11d PR) after a shoulder
    /// change: the next tracker pass sends them.
    pub(in crate::game) fn sync_shoulder_parrots(
        &mut self,
        connection: ConnectionId,
        shoulders: &plank_game::entity::mob::shoulder::ShoulderData,
    ) {
        let left = plank_game::entity::mob::shoulder::ShoulderData::parrot_variant(&shoulders.left);
        let right =
            plank_game::entity::mob::shoulder::ShoulderData::parrot_variant(&shoulders.right);
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.data.set(player_data::SHOULDER_PARROT_LEFT, |v| {
                v.shoulder_left = left;
            });
            tracked.data.set(player_data::SHOULDER_PARROT_RIGHT, |v| {
                v.shoulder_right = right;
            });
        }
    }

    /// `LivingEntity.stopFallFlying` (M10b B31): the flag set then cleared, so the flags are
    /// sent again even when the player was not gliding (the client's own guess is corrected).
    pub(in crate::game) fn stop_fall_flying(&mut self, connection: ConnectionId) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.data.set_flag(FLAG_FALL_FLYING, true);
            tracked.data.set_flag(FLAG_FALL_FLYING, false);
        }
    }

    /// Whether a player is sprinting (shared flags bit 3).
    pub(in crate::game) fn is_sprinting(&self, connection: ConnectionId) -> bool {
        self.tracked
            .get(&connection)
            .is_some_and(|t| t.data.values.flags & FLAG_SPRINTING != 0)
    }

    /// `Entity.isShiftKeyDown`: the shared shift flag, the key of the last input packet,
    /// whatever the pose and flying or not.
    pub(in crate::game) fn is_holding_shift(&self, connection: ConnectionId) -> bool {
        self.tracked
            .get(&connection)
            .is_some_and(|t| t.data.values.flags & FLAG_SHIFT_KEY_DOWN != 0)
    }

    /// Whether a player is crouching (its pose), for the eye height of a drop.
    pub(in crate::game) fn is_crouching(&self, connection: ConnectionId) -> bool {
        self.tracked
            .get(&connection)
            .is_some_and(|t| t.data.values.pose == pose::CROUCHING)
    }
}

/// `sendDirtyEntityData`: dirty synched data (refreshing the pairing snapshot), then the
/// dirty attributes `attributes` (taken from the player's map by the caller).
pub(super) fn dirty_data(tracked: &mut Tracked, attributes: Vec<AttributeSnapshot>) -> Vec<Bytes> {
    let mut packets = Vec::new();
    let mut items = tracked.data.pack_dirty().unwrap_or_default();
    if !items.is_empty() {
        tracked.pairing_values = tracked.data.values.non_default();
    }
    items.extend(
        std::mem::take(&mut tracked.effect_dirty)
            .into_iter()
            .map(|(index, value)| EntityDataItem { index, value }),
    );
    items.sort_by_key(|item| item.index);
    if !items.is_empty() {
        packets.extend(encode(&SetEntityData {
            entity_id: VarInt(tracked.entity_id),
            items,
        }));
    }
    if !attributes.is_empty() {
        packets.extend(encode(&UpdateAttributes {
            entity_id: VarInt(tracked.entity_id),
            attributes,
        }));
    }
    packets
}

/// `Player.updatePlayerPose` of `player` ([`Player::update_pose`]: swimming, then gliding
/// (M10b B31), then Riptide's spin (`isAutoSpinAttack`: living flag bit 4, M10b B36), then
/// crouching with the tracked shift key; a pose that does not fit the blocks falls back to
/// crouching, then swimming), and its synched pose.
fn refresh_pose(tracked: &mut Tracked, player: &mut Player, chunks: &ChunkManager) {
    let shift_key_down = tracked.data.values.flags & FLAG_SHIFT_KEY_DOWN != 0;
    let spin_attack = player.living().use_state.flags & SPIN_FLAG != 0;
    player.update_pose(chunks, shift_key_down, spin_attack);
    let pose = player.pose().id();
    tracked.data.set(player_data::POSE, |v| v.pose = pose);
}
