//! Ender pearls (M10b design B21, B22; PJ §1.8; X1 S6): the vanish rule, the throwable tick,
//! the owner's teleport to the pearl's start-of-tick position with 5 `ender_pearl` damage and
//! the teleport sound, and the `ender_pearl` ticket requests.
//!
//! # The tick (`ThrownEnderpearl.tick`)
//!
//! The owner is resolved first (dead players included), in the level or, for a player, in
//! any level ([`PlayerPort::player_elsewhere`], M12 Q3). A pearl whose owner is a dead player
//! is discarded when `ender_pearls_vanish_on_death` is on, unless that player is watching the
//! end credits; otherwise it runs the throwable tick (`throwable::flight`). Still alive, a
//! player-owned pearl asks for its owner's `ender_pearl` ticket ([`EntityEvent::PearlTicket`])
//! when it changed chunk this tick or its ticket timer ran out.
//!
//! Vanilla keeps the timer in the pearl (0 when created or loaded, so the first tick asks; 40
//! after each request). Plank keeps no timer: it asks on the ticks whose count is 1 modulo 40
//! (the first tick, then every 40) and at every chunk change. Each request resets the ticket
//! to 40 ticks, so the pearl's chunks never lose the ticket earlier than vanilla's, and a
//! dead pearl's ticket lasts at most as long.
//!
//! # The hit (`onHit`)
//!
//! An entity hit hurts the entity with `thrown` 0 (refused by players). Then, with an owner
//! that may teleport (in the level and alive; on 26.3 not asleep, as Paper): a connected player
//! owner is teleported to the pearl's **start-of-tick position** keeping the rotation
//! ([`PlayerChange::Teleport`]; the application also resets the fall distance and the impulse
//! context), Paper's endermite roll is drawn (no endermite in M10b, M11), a pearl on portal
//! cooldown puts its owner on portal cooldown (M12 Q3), the owner takes 5 `ender_pearl` damage
//! without knockback, and `entity.player.teleport` (PLAYERS) plays at the destination (X1 S6:
//! `player_position`, `damage_event`, the sound, the pearl's removal); a record owner is moved
//! there with its fall distance reset. A player owner in another level that is alive
//! (`canUsePortal`) is moved into the pearl's level by the application
//! ([`EntityEvent::PearlOwnerTravel`], which lands it the same way), after the endermite roll
//! (M12 Q3). The pearl is then discarded, whoever owned it.
//!
//! The player file side of B22 (pearls saved with the player, removed on quit, re-added on
//! join) is `plank-app`'s `game/player/pearls.rs`.

use plank_types::{ChunkPos, Vec3};

use super::hit::MoveHit;
use super::motion::THROWABLE_GRAVITY;
use super::throwable::{alive, flight, hit_target};
use super::{get, resolve_uuid};
use crate::entity::events::EntityEvent;
use crate::entity::mob::kinds::endermite;
use crate::entity::players::{HitKnockback, PlayerChange, PlayerElsewhere, PlayerHit, PlayerPort};
use crate::entity::{EntityRef, RemovalReason, remove_entity};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// The damage a pearl's teleport deals its player owner.
pub const TELEPORT_DAMAGE: f32 = 5.0;
/// The sound at a pearl's destination.
pub const TELEPORT_SOUND: &str = "minecraft:entity.player.teleport";
/// How often a live pearl refreshes its ticket (`TicketType.ENDER_PEARL`'s timeout).
pub const TICKET_PERIOD: i32 = 40;

/// One ender pearl tick (`ThrownEnderpearl.tick` and `onHit`, B21); see the module
/// documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(start) = world.context_ref().entities.get(id).map(|e| e.base.pos) else {
        return;
    };
    let Some(projectile) = get(world.as_dyn(), id) else {
        return;
    };
    let owner_uuid = projectile.common.owner;
    let owner = owner_uuid.and_then(|uuid| resolve_uuid(world.as_dyn(), players, uuid));
    let elsewhere = elsewhere_owner(players, owner, owner_uuid);
    // The official server has moved such an owner before the pearl's next tick: the pearl
    // waits for it.
    if elsewhere.is_some_and(|other| other.changing_level) {
        return;
    }
    let dead_player_owner = match (owner, elsewhere) {
        (Some(EntityRef::Player(player)), _) => players.living(player).is_some_and(|l| !l.alive),
        (None, Some(other)) => !other.alive && !other.won_game,
        _ => false,
    };
    if dead_player_owner && world.context_ref().rules.ender_pearls_vanish_on_death {
        remove_entity(world, id, RemovalReason::Discarded);
    } else if let Some(hit) = flight(world, players, id, THROWABLE_GRAVITY) {
        on_hit(world, players, id, &hit);
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if !entity.base.is_alive() {
        return;
    }
    let chunk = chunk_of(entity.base.pos);
    let timer_out = entity.base.tick_count.rem_euclid(TICKET_PERIOD) == 1;
    let player_owner = matches!(owner, Some(EntityRef::Player(_))) || elsewhere.is_some();
    if let (true, Some(uuid)) = (player_owner, owner_uuid)
        && (timer_out || chunk != chunk_of(start))
    {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::PearlTicket { owner: uuid, chunk });
    }
}

/// The owner as a player the level does not hold, when it did not resolve in the level.
fn elsewhere_owner(
    players: &dyn PlayerPort,
    owner: Option<EntityRef>,
    uuid: Option<u128>,
) -> Option<PlayerElsewhere> {
    match (owner, uuid) {
        (None, Some(uuid)) => players.player_elsewhere(uuid),
        _ => None,
    }
}

/// The chunk of a position (`SectionPos.blockToSectionCoord` of the floored x and z).
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor, saturating")]
fn chunk_of(pos: Vec3) -> ChunkPos {
    ChunkPos::new((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4)
}

/// `ThrownEnderpearl.onHit` (see the module documentation).
fn on_hit(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, hit: &MoveHit) {
    if !hit_target(world, players, id, hit, true) || !alive(world.as_dyn(), id) {
        return;
    }
    let Some((destination, cooldown)) = world
        .context_ref()
        .entities
        .get(id)
        .map(|e| (e.base.old_pos, e.base.portal_cooldown > 0))
    else {
        return;
    };
    // `ThrownEnderpearl.onHit` calls `super.onHit` first: the landing post precedes the
    // teleport.
    super::hurting::land_event(world, id, hit);
    let owner_uuid = get(world.as_dyn(), id).and_then(|p| p.common.owner);
    let owner = super::owner(world.as_dyn(), players, id);
    match owner {
        Some(EntityRef::Player(player)) => {
            // A sleeping owner is not teleported: the pearl is gone and nothing else
            // happens (the official `isAllowedToTeleportOwner` and Paper's
            // `ServerPlayer.teleport`; measured on the Paper 26.3 and 26.4 servers,
            // `differential_paper_gates`).
            let refused = players.sleeping(player).is_some();
            if let Some(before) = players
                .living(player)
                .filter(|living| living.alive && !refused)
            {
                players.apply(
                    world,
                    player,
                    PlayerChange::Teleport {
                        pos: destination,
                        keep_rotation: true,
                        keep_delta: false,
                    },
                );
                // Paper rolls for an endermite after the teleport and spawns it at the owner's
                // position before it (reason `ENDER_PEARL`).
                if world.context().entity_random.next_float() < 0.05 {
                    endermite::spawn_from_pearl(world, before.feet, before.yaw, before.pitch);
                }
                if cooldown {
                    players.apply(world, player, PlayerChange::SetPortalCooldown);
                }
                let hit = PlayerHit {
                    source: DamageSource::of("minecraft:ender_pearl"),
                    amount: TELEPORT_DAMAGE,
                    knockback: HitKnockback::None,
                };
                players.hurt(world, player, &hit);
                teleport_sound(world, destination);
            }
        }
        Some(EntityRef::Stored(record)) => {
            if let Some(entity) = world.context().entities.get_mut(record) {
                entity.base.pos = destination;
                entity.base.fall_distance = 0.0;
                entity.base.sync_position = true;
                entity.base.forget_known_position();
                world.context().entities.moved(record);
                teleport_sound(world, destination);
            }
        }
        None => {
            // M12 Q3: a player owner in another level crosses into the pearl's level.
            if let (Some(uuid), Some(other)) =
                (owner_uuid, elsewhere_owner(players, owner, owner_uuid))
                && other.alive
            {
                world
                    .context()
                    .events
                    .entities
                    .push(EntityEvent::PearlOwnerTravel {
                        owner: uuid,
                        pos: destination,
                        cooldown,
                    });
                let _endermite = world.context().entity_random.next_float() < 0.05;
            }
        }
    }
    remove_entity(world, id, RemovalReason::Discarded);
}

/// `entity.player.teleport` (PLAYERS, volume 1, pitch 1) at `pos`, heard by everyone.
pub fn teleport_sound(world: &mut dyn BlockWorld, pos: Vec3) {
    if let Some(sound) = crate::blocks::sign::sound_id(TELEPORT_SOUND) {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: SoundSource::Players,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
    }
}
