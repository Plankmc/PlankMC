//! Sending block changes to players (design D7 steps 6a and 9a) and the world outbox's
//! packet side effects.
//!
//! * [`broadcast_block_changes`] is vanilla's `ChunkHolder.broadcastChanges` for every chunk
//!   with changes, in the order the chunks first changed: per section with changes, bottom
//!   first, one `block_update` when exactly one block changed, else a
//!   `section_blocks_update` with the positions in Paper's set order; each followed by the
//!   `block_entity_data` of the changed blocks whose block entity has an update packet. The
//!   packets go to every player the chunk was sent to. The holder's `light_update` goes out
//!   just before, from the light module (`game::light::broadcast`, M8 D35).
//! * [`send_acks`] sends each player's `block_changed_ack` with the highest sequence seen
//!   since the last one (vanilla's connection tick).
//! * [`dispatch_events`] turns the outbox's level events, sounds, block events and crack
//!   overlays into packets for the players in range, in push order, and logs the updater
//!   cap and mismatched block entities. Drops and item spawns are returned, in push order,
//!   for the item entity code (`game::entities`, M7 W3-K). It serves the three outbox drains
//!   of M9 design D7 (`game::level_tick`): the `block_event` packets of the queued block
//!   events (D8) leave in drain 2, after the block-change broadcast, to every player within
//!   64 blocks of the block's corner.

use bytes::Bytes;
use plank_game::world::events::{Particle, SoundSource, WorldEvent, relative_to_block};
use plank_nbt::Tag;
use plank_ports::{ConnectionId, LevelId};
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::particles::particle_randomization;
use plank_protocol::packets::play::{
    BlockChangedAck, BlockDestruction, BlockEntityData, BlockEvent, BlockUpdate,
    BossEventOperation, LevelEvent, LevelParticles, ParticleOptions, SectionBlockChange,
    SectionBlocksUpdate, Sound, SoundEventRef, TrailParticle, VibrationParticle,
};
use plank_protocol::types::{Nbt, VarInt};
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::{BlockPos, SectionPos, Vec3};
use plank_world::{Chunk, LocalPos, sends_update_packet};
use rustc_hash::FxHashMap;
use tracing::{error, warn};

use super::block_world::BlockChanges;
use super::chunks::ChunkManager;
use super::player::Player;
use super::update_tags::update_tag;

/// Range of level events and block events (blocks).
const LEVEL_EVENT_RANGE: f64 = 64.0;
/// `ServerLevel.sendParticles`: players within this many blocks see a particle.
const PARTICLE_RANGE: f64 = 32.0;
/// The same with `overrideLimiter`.
const PARTICLE_RANGE_OVERRIDE: f64 = 512.0;
/// Range of `block_destruction` overlays (blocks).
const DESTRUCTION_RANGE: f64 = 32.0;

fn encode<P: Packet + Encode>(packet: &P) -> Option<Bytes> {
    match encode_packet(packet) {
        Ok(bytes) => Some(Bytes::from(bytes)),
        Err(e) => {
            warn!("failed to encode {}: {e}", P::NAME);
            None
        }
    }
}

fn to_var(value: impl TryInto<i32>) -> VarInt {
    VarInt(value.try_into().unwrap_or(i32::MAX))
}

/// The `block_entity_data` packet of the block entity at `pos` in `chunk`, if its block
/// (`state`) has one with an update packet (`broadcastBlockEntityIfNeeded`). The tag is the
/// type's update tag, an empty compound when it has no fields.
pub(crate) fn block_entity_packet(
    chunk: &Chunk,
    pos: BlockPos,
    state: u16,
) -> Option<BlockEntityData> {
    plank_world::expected_block_entity(state)?;
    let entity = chunk
        .block_entities()
        .get(LocalPos::from_block(pos.x, pos.y, pos.z))?;
    if !sends_update_packet(entity.kind) {
        return None;
    }
    let tag = update_tag(entity.kind, state, &entity.nbt);
    // Paper's decorated pot hides its contents: with no sherds its update tag is
    // empty and no block entity packet goes out for it at all.
    let is_pot = plank_data::registry::static_registry("minecraft:block_entity_type")
        .and_then(|registry| registry.entry(entity.kind))
        == Some("minecraft:decorated_pot");
    if tag.is_none() && is_pot {
        return None;
    }
    let tag = tag.unwrap_or_default();
    Some(BlockEntityData {
        pos,
        kind: to_var(entity.kind),
        data: Nbt(Some(Tag::Compound(tag))),
    })
}

/// D7 step 6a: block updates for every chunk with changes (see the module documentation).
pub(crate) fn broadcast_block_changes(
    changes: &mut BlockChanges,
    chunks: &ChunkManager,
    players: &mut FxHashMap<ConnectionId, Player>,
) {
    if changes.changed.is_empty() && changes.entity_only.is_empty() {
        return;
    }
    let mut connections: Vec<ConnectionId> = players.keys().copied().collect();
    connections.sort_unstable();
    // Positions whose block entity packet the state-change loop below already sent
    // (a position can be in both sets in one tick).
    let mut entity_sent: rustc_hash::FxHashSet<BlockPos> = rustc_hash::FxHashSet::default();
    for (chunk_pos, mut changed) in changes.changed.drain(..) {
        let sections = changed.take();
        // A chunk unloaded since its change has no viewers left.
        let Some(chunk) = chunks.get(chunk_pos) else {
            continue;
        };
        let viewers: Vec<ConnectionId> = connections
            .iter()
            .copied()
            .filter(|id| players.get(id).is_some_and(|p| p.is_chunk_sent(chunk_pos)))
            .collect();
        if viewers.is_empty() {
            continue;
        }
        let mut packets: Vec<Bytes> = Vec::new();
        for (section_y, positions) in sections {
            let section = SectionPos::new(chunk_pos.x, section_y, chunk_pos.z);
            let blocks: Vec<(BlockPos, u16)> = positions
                .iter()
                .map(|&packed| {
                    let pos = relative_to_block(section, packed);
                    let state = chunk.block(local(pos.x), pos.y, local(pos.z));
                    (pos, state)
                })
                .collect();
            if let [(pos, state)] = blocks.as_slice() {
                packets.extend(encode(&BlockUpdate {
                    pos: *pos,
                    state: to_var(*state),
                }));
            } else {
                let packed = blocks
                    .iter()
                    .map(|(pos, state)| SectionBlockChange {
                        x: local_u8(pos.x),
                        y: local_u8(pos.y),
                        z: local_u8(pos.z),
                        state: i32::from(*state),
                    })
                    .collect();
                packets.extend(encode(&SectionBlocksUpdate {
                    section,
                    changes: packed,
                }));
            }
            for (pos, state) in &blocks {
                if let Some(packet) = block_entity_packet(chunk, *pos, *state) {
                    packets.extend(encode(&packet));
                }
                entity_sent.insert(*pos);
            }
        }
        for id in viewers {
            if let Some(player) = players.get_mut(&id) {
                for packet in &packets {
                    player.send_bytes(packet);
                }
            }
        }
    }
    // Block-entity-only changes (`BlockEntity.setChanged` without a state change):
    // their data packets go out, no block update.
    for (chunk_pos, positions) in changes.entity_only.drain(..) {
        let Some(chunk) = chunks.get(chunk_pos) else {
            continue;
        };
        let viewers: Vec<ConnectionId> = connections
            .iter()
            .copied()
            .filter(|id| players.get(id).is_some_and(|p| p.is_chunk_sent(chunk_pos)))
            .collect();
        if viewers.is_empty() {
            continue;
        }
        let mut packets: Vec<Bytes> = Vec::new();
        for pos in &positions {
            if entity_sent.contains(pos) {
                continue;
            }
            let state = chunk.block(local(pos.x), pos.y, local(pos.z));
            if let Some(packet) = block_entity_packet(chunk, *pos, state) {
                packets.extend(encode(&packet));
            }
        }
        for id in viewers {
            if let Some(player) = players.get_mut(&id) {
                for packet in &packets {
                    player.send_bytes(packet);
                }
            }
        }
    }
}

fn local(coord: i32) -> usize {
    // `& 15` keeps 0..=15.
    #[allow(clippy::cast_sign_loss)]
    let local = (coord & 15) as usize;
    local
}

fn local_u8(coord: i32) -> u8 {
    // `& 15` keeps 0..=15.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let local = (coord & 15) as u8;
    local
}

/// D7 step 9a: each player's `block_changed_ack`, right before the flush.
pub(crate) fn send_acks(changes: &mut BlockChanges, players: &mut FxHashMap<ConnectionId, Player>) {
    for (id, sequence) in changes.take_acks() {
        if let Some(player) = players.get_mut(&id) {
            player.send(&BlockChangedAck {
                sequence: VarInt(sequence),
            });
        }
    }
}

fn distance_squared(a: Vec3, b: [f64; 3]) -> f64 {
    let (dx, dy, dz) = (a.x - b[0], a.y - b[1], a.z - b[2]);
    dx * dx + dy * dy + dz * dz
}

/// A domain particle as the protocol's particle option.
fn particle_options(particle: &Particle) -> ParticleOptions {
    match *particle {
        Particle::Trail {
            target,
            color,
            duration,
        } => ParticleOptions::Trail(TrailParticle {
            target: Vec3 {
                x: target[0],
                y: target[1],
                z: target[2],
            },
            color,
            duration: VarInt(duration),
        }),
        Particle::Vibration {
            destination,
            arrival_ticks,
        } => ParticleOptions::Vibration(VibrationParticle {
            destination: match destination {
                plank_game::world::game_event::PositionSource::Block(pos) => {
                    plank_protocol::packets::play::particles::PositionSource::Block(pos.pack())
                }
                plank_game::world::game_event::PositionSource::Entity { entity, y_offset } => {
                    plank_protocol::packets::play::particles::PositionSource::Entity {
                        id: VarInt(entity.id()),
                        y_offset,
                    }
                }
            },
            arrival_ticks: VarInt(arrival_ticks),
        }),
        Particle::Simple(id) => ParticleOptions::Simple(i32::try_from(id).unwrap_or(0)),
        Particle::Block(state) => ParticleOptions::Block(VarInt(i32::from(state))),
        Particle::Item(item) => ParticleOptions::Item(item_template(item)),
    }
}

/// The wire template of one `item` with default components, in the running version.
fn item_template(item: plank_items::ItemId) -> plank_protocol::types::EncodedStackTemplate {
    use plank_items::wire::{Wire as _, Writer};
    let template = plank_items::ItemStackTemplate::of(item);
    let mut out = Vec::new();
    match template.write(&mut Writer::new(&mut out)) {
        Ok(()) => plank_protocol::types::EncodedStackTemplate::from_wire(out),
        Err(_) => plank_protocol::types::EncodedStackTemplate::bare(i32::from(item.raw()), 1),
    }
}

/// `ServerLevel.sendParticles`: the players within 32 blocks of the particle (512 with
/// `override_limiter`) get one `level_particles`, with the default randomization.
fn send_particles(players: &mut FxHashMap<ConnectionId, Player>, event: &WorldEvent) {
    let WorldEvent::Particles {
        particle,
        override_limiter,
        always_show,
        pos,
        dist,
        max_speed,
        count,
    } = event
    else {
        return;
    };
    let (override_limiter, pos) = (*override_limiter, *pos);
    let packet = LevelParticles {
        particle: particle_options(particle),
        override_limiter,
        always_show: *always_show,
        x: pos[0],
        y: pos[1],
        z: pos[2],
        x_dist: dist[0],
        y_dist: dist[1],
        z_dist: dist[2],
        x_max_speed: max_speed[0],
        y_max_speed: max_speed[1],
        z_max_speed: max_speed[2],
        count: VarInt(*count),
        randomization: VarInt(particle_randomization::DEFAULT),
    };
    let range = if override_limiter {
        PARTICLE_RANGE_OVERRIDE
    } else {
        PARTICLE_RANGE
    };
    if let Some(bytes) = encode(&packet) {
        broadcast_near(players, None, pos, range, &bytes);
    }
}

fn corner(pos: BlockPos) -> [f64; 3] {
    [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)]
}

/// `PlayerList.broadcast(except, x, y, z, range, ...)`: every player but `except` (an entity
/// id) strictly within `range` of `at`, in connection order.
fn broadcast_near(
    players: &mut FxHashMap<ConnectionId, Player>,
    except: Option<i32>,
    at: [f64; 3],
    range: f64,
    packet: &Bytes,
) {
    let mut ids: Vec<ConnectionId> = players
        .iter()
        .filter(|(_, p)| Some(p.entity_id()) != except)
        .filter(|(_, p)| distance_squared(p.pos(), at) < range * range)
        .map(|(id, _)| *id)
        .collect();
    ids.sort_unstable();
    for id in ids {
        if let Some(player) = players.get_mut(&id) {
            player.send_bytes(packet);
        }
    }
}

/// `BlockPos.containing`.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor")]
fn containing(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `ServerLevel.globalLevelEvent` with `global_sound_events` on: every player gets the level
/// event with `global` set. In the event's level the position is the block centre when within
/// 32 blocks of the player, else 32 blocks from the player towards it; in another level it is
/// the player's own position.
fn broadcast_global_level_event(
    players: &mut FxHashMap<ConnectionId, Player>,
    except: Option<i32>,
    level: LevelId,
    event: i32,
    pos: BlockPos,
    data: i32,
) {
    let center = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    let mut ids: Vec<ConnectionId> = players.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        let Some(player) = players.get(&id) else {
            continue;
        };
        if Some(player.entity_id()) == except {
            continue;
        }
        let at = player.pos();
        let sound_pos = if player.level() == level {
            let (dx, dy, dz) = (center.x - at.x, center.y - at.y, center.z - at.z);
            let distance = (dx * dx + dy * dy + dz * dz).sqrt();
            if distance < 32.0 {
                center
            } else {
                Vec3::new(
                    at.x + dx / distance * 32.0,
                    at.y + dy / distance * 32.0,
                    at.z + dz / distance * 32.0,
                )
            }
        } else {
            at
        };
        let packet = LevelEvent {
            event,
            pos: containing(sound_pos),
            data,
            global: true,
        };
        if let Some(bytes) = encode(&packet)
            && let Some(player) = players.get_mut(&id)
        {
            player.send_bytes(&bytes);
        }
    }
}

/// The level events Paper sends with its own relative placement instead of
/// `globalLevelEvent` (see [`broadcast_paper_relative_level_event`]): the end-portal
/// spawn (`LevelEvent.SOUND_END_PORTAL_SPAWN`, its `EnderEyeItem` patch) and the wither
/// spawn (`LevelEvent.SOUND_WITHER_BOSS_SPAWN`, its twin patch).
pub(crate) const END_PORTAL_SPAWN_EVENT: i32 = 1038;
/// The wither spawn level event (`LevelEvent.SOUND_WITHER_BOSS_SPAWN`).
pub(crate) const WITHER_SPAWN_EVENT: i32 = 1023;

/// Paper's relative placement for the end-portal and wither spawn sounds (replacing the
/// vanilla `globalLevelEvent` call at those sites): with `global_sound_events` on, every
/// player of every level gets the event with `global` set; off, only this level's
/// players within the sound radius (the configured radius, 64 blocks by default here).
/// The position is the event's own block within the view distance (horizontal), else
/// that far from the player toward it horizontally, at the event's height.
#[allow(clippy::too_many_arguments)] // the packet's fields and the rule
fn broadcast_paper_relative_level_event(
    players: &mut FxHashMap<ConnectionId, Player>,
    except: Option<i32>,
    level: LevelId,
    event: i32,
    pos: BlockPos,
    data: i32,
    global_sound_events: bool,
    view_distance_blocks: i32,
) {
    let view = f64::from(view_distance_blocks);
    let radius_squared = 64.0 * 64.0;
    let mut ids: Vec<ConnectionId> = players.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        let Some(player) = players.get(&id) else {
            continue;
        };
        if Some(player.entity_id()) == except {
            continue;
        }
        if !global_sound_events && player.level() != level {
            continue;
        }
        let at = player.pos();
        let (dx, dz) = (f64::from(pos.x) - at.x, f64::from(pos.z) - at.z);
        let distance_squared = dx * dx + dz * dz;
        if !global_sound_events && distance_squared > radius_squared {
            continue;
        }
        let out_pos = if distance_squared > view * view {
            let length = distance_squared.sqrt();
            #[allow(
                clippy::cast_possible_truncation,
                reason = "Java's (int) cast of the relative position"
            )]
            BlockPos::new(
                (at.x + dx / length * view) as i32,
                pos.y,
                (at.z + dz / length * view) as i32,
            )
        } else {
            pos
        };
        let packet = LevelEvent {
            event,
            pos: out_pos,
            data,
            global: true,
        };
        if let Some(bytes) = encode(&packet)
            && let Some(player) = players.get_mut(&id)
        {
            player.send_bytes(&bytes);
        }
    }
}

/// `playSeededSound`: `sound` to the players within its range (`SoundEvent.getRange`: the
/// event's fixed range, else 16 blocks, more for louder sounds) but `except`.
#[allow(clippy::too_many_arguments)] // the packet's fields
fn send_sound(
    players: &mut FxHashMap<ConnectionId, Player>,
    sound: SoundEventRef,
    source: SoundSource,
    pos: [f64; 3],
    volume: f32,
    pitch: f32,
    except: Option<i32>,
    seed: i64,
) {
    let range = sound_range(&sound, volume);
    let Some(packet) = encode(&Sound {
        sound,
        source: VarInt(source as i32),
        x: sound_coord(pos[0]),
        y: sound_coord(pos[1]),
        z: sound_coord(pos[2]),
        volume,
        pitch,
        seed,
    }) else {
        return;
    };
    broadcast_near(players, except, pos, range, &packet);
}

/// Sends one outbox sound (the caller draws its seed): the inline sounds and the ones
/// deferred after an item spawn.
#[allow(clippy::too_many_arguments, reason = "the sound packet's fields")]
pub(crate) fn send_sound_event(
    players: &mut FxHashMap<ConnectionId, Player>,
    changes: &mut BlockChanges,
    sound: u32,
    source: SoundSource,
    pos: [f64; 3],
    volume: f32,
    pitch: f32,
    except: Option<i32>,
) {
    if let Some(sound) = SoundEventRef::registry(sound) {
        let seed = changes.next_seed();
        send_sound(players, sound, source, pos, volume, pitch, except, seed);
    }
}

/// One `level_event` outbox entry: `ServerLevel.globalLevelEvent` reads the rule; off,
/// the event is a plain `levelEvent`. The end-portal and wither spawn events are Paper's
/// own relative placement in both rule states (see
/// [`broadcast_paper_relative_level_event`]).
#[allow(clippy::too_many_arguments)] // the packet's fields and the rule
fn send_level_event(
    players: &mut FxHashMap<ConnectionId, Player>,
    level: LevelId,
    view_distance_blocks: i32,
    global_sound_events: bool,
    event: i32,
    pos: BlockPos,
    data: i32,
    global: bool,
    except: Option<i32>,
) {
    if global && (event == END_PORTAL_SPAWN_EVENT || event == WITHER_SPAWN_EVENT) {
        broadcast_paper_relative_level_event(
            players,
            except,
            level,
            event,
            pos,
            data,
            global_sound_events,
            view_distance_blocks,
        );
    } else if global && global_sound_events {
        broadcast_global_level_event(players, except, level, event, pos, data);
    } else if let Some(packet) = encode(&LevelEvent {
        event,
        pos,
        data,
        global: false,
    }) {
        broadcast_near(players, except, corner(pos), LEVEL_EVENT_RANGE, &packet);
    }
}

/// `SoundEvent.getRange(volume)`: a direct event's fixed range, else `16 × max(volume, 1)`
/// blocks.
pub(crate) fn sound_range(sound: &SoundEventRef, volume: f32) -> f64 {
    match sound {
        SoundEventRef::Direct {
            fixed_range: Some(range),
            ..
        } => f64::from(*range),
        _ => 16.0 * f64::from(volume.max(1.0)),
    }
}

/// Sends the outbox's packet side effects, in push order (see the module documentation), and
/// returns the item events (`DropResources`, `SpawnItem`) and experience awards
/// (`AwardExperience`) in push order; with `defer_late_sounds`, the sounds pushed after an
/// item event ride along in it, so the caller can send them after the item packets (the
/// outbox's own order, as Paper's immediate sends have it).
pub(crate) fn dispatch_events(
    changes: &mut BlockChanges,
    players: &mut FxHashMap<ConnectionId, Player>,
    level: LevelId,
    defer_late_sounds: bool,
    view_distance_blocks: i32,
) -> Vec<WorldEvent> {
    let events: Vec<WorldEvent> = changes.context.events.drain().collect();
    let mut items = Vec::new();
    let mut late = false;
    for event in events {
        match event {
            WorldEvent::LevelEvent {
                event,
                pos,
                data,
                global,
                except,
            } => send_level_event(
                players,
                level,
                view_distance_blocks,
                changes.context.rules.global_sound_events,
                event,
                pos,
                data,
                global,
                except,
            ),
            event @ WorldEvent::Sound { .. } if defer_late_sounds && late => items.push(event),
            WorldEvent::Sound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except,
            } => send_sound_event(players, changes, sound, source, pos, volume, pitch, except),
            WorldEvent::DirectSound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except,
            } => {
                let sound = SoundEventRef::Direct {
                    location: sound.location.clone(),
                    fixed_range: sound.fixed_range,
                };
                let seed = changes.next_seed();
                send_sound(players, sound, source, pos, volume, pitch, except, seed);
            }
            // D8: a block event whose handler returned true (`ServerLevel.runBlockEvents`).
            WorldEvent::BlockEvent { pos, block, b0, b1 } => {
                if let Some(packet) = encode(&BlockEvent {
                    pos,
                    b0,
                    b1,
                    block: to_var(block),
                }) {
                    broadcast_near(players, None, corner(pos), LEVEL_EVENT_RANGE, &packet);
                }
            }
            WorldEvent::BlockDestruction {
                breaker,
                pos,
                progress,
            } => {
                // Stages outside 0..=9 remove the overlay; vanilla writes −1 as 255.
                let progress = u8::try_from(progress).unwrap_or(u8::MAX);
                if let Some(packet) = encode(&BlockDestruction {
                    entity_id: VarInt(breaker),
                    pos,
                    progress,
                }) {
                    // `destroyBlockProgress` measures from the player to the block corner.
                    broadcast_near(
                        players,
                        Some(breaker),
                        corner(pos),
                        DESTRUCTION_RANGE,
                        &packet,
                    );
                }
            }
            WorldEvent::RaidBarProgress {
                bar,
                players: viewers,
                progress,
            } => super::village::raids::send_bar(
                players,
                &viewers,
                bar,
                BossEventOperation::UpdateProgress(progress),
            ),
            // D30: the neighbour updater's debug listener.
            WorldEvent::NeighborUpdate { pos } => changes.debug_audience.send(players, pos),
            WorldEvent::ChainedUpdatesCapped { pos } => {
                error!(
                    "Too many chained neighbor updates. Skipping the rest. First skipped position: {pos}"
                );
            }
            WorldEvent::MismatchedBlockEntity { pos, kind, state } => {
                warn!("Found mismatched block entity @ {pos}: type = {kind}, state = {state}");
            }
            item @ (WorldEvent::DropResources { .. }
            | WorldEvent::SpawnItem { .. }
            | WorldEvent::AwardExperience { .. }) => {
                late = true;
                items.push(item);
            }
            // M9b D12, D40: `ServerLevel.sendParticles` — the players within 32 blocks of
            // `pos` (512 with `override_limiter`) get one `level_particles` with the default
            // randomization.
            event @ WorldEvent::Particles { .. } => send_particles(players, &event),
        }
    }
    items
}

#[cfg(test)]
mod tests;
