//! The application's player port (M10b design B9): the outbox drained before a hurt (X1 S4's
//! wire order), the hit's knockback, a death handed to the drain, teleports and effects.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use plank_data::entities::{entity_type_id, entity_type_named};
use plank_game::entity::events::EntityEvent;
use plank_game::entity::players::{HitKnockback, PlayerChange, PlayerHit, PlayerPort};
use plank_game::entity::projectile::Projectile;
use plank_game::entity::{Entity, EntityBase, EntityKind, EntityRef, RemovalReason};
use plank_game::living::damage::DamageSource;
use plank_game::living::effects::{MobEffectInstance, effect_id};
use plank_game::world::BlockWorld;
use plank_game::world::events::SoundSource;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    PlayerPosition, Sound, SoundEventRef, UpdateMobEffect, relative,
};
use plank_types::Vec3;

use super::super::super::ServerState;
use std::time::Instant;

use plank_ports::JoinRequest;
use plank_ports::testing::MemoryStorage;
use plank_protocol::packets::play;
use plank_types::GameProfile;

use super::super::super::Inbound;
use super::super::super::tests::{Channel, Recorder, pump};
use super::super::tests::{decode, packets, ready};

/// A sent packet: id and body.
type Sent = (i32, Vec<u8>);

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn sound_id(name: &str) -> u32 {
    plank_data::registry::static_registry("minecraft:sound_event")
        .and_then(|r| r.id_of(name))
        .unwrap()
}

/// A floating arrow record beside the player, paired at once.
fn arrow(state: &mut ServerState, pos: Vec3) -> i32 {
    let name = "minecraft:arrow";
    let info = entity_type_named(name).unwrap();
    let mut entity = Entity {
        base: EntityBase::new(
            0,
            0,
            i32::from(entity_type_id(name).unwrap()),
            pos,
            info.width,
            info.height,
        ),
        kind: EntityKind::Projectile(Box::new(Projectile::for_type(name).unwrap())),
    };
    entity.base.no_gravity = true;
    state.add_store_entity(entity)
}

/// An arrow hit worth `amount` from record `arrow`, without an owner.
fn arrow_hit(arrow: i32, amount: f32, knockback: HitKnockback) -> PlayerHit {
    let mut source = DamageSource::of("minecraft:arrow");
    source.direct = Some(EntityRef::Stored(arrow));
    source.causing = Some(EntityRef::Stored(arrow));
    PlayerHit {
        source,
        amount,
        knockback,
    }
}

/// Player 1, hurtable (no invulnerability left from a previous hurt).
fn ready_to_hurt(state: &mut ServerState) -> i32 {
    let player = state.players.get_mut(&1).unwrap();
    let living = player.living_mut();
    living.invulnerable_time = 0;
    living.last_hurt = 0.0;
    player.entity_id()
}

fn sound_of(body: &[u8]) -> i32 {
    match decode::<Sound>(body).sound {
        SoundEventRef::Registry(id) => id,
        SoundEventRef::Direct { .. } => -1,
    }
}

/// A second player (connection 2, "Bravo") placed and loaded beside the first.
fn second_player(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 2,
            profile: GameProfile::offline("Bravo"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    state.tick(Instant::now());
    pump(state, storage, channel);
    state.tick(Instant::now());
    state.handle_packet(2, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    recorder
}

/// Where each of `wanted` first appears in what `recorder` received (panics when missing).
fn positions(recorder: &Recorder, wanted: &[&dyn Fn(&Sent) -> bool]) -> Vec<usize> {
    let sent = packets(recorder);
    wanted
        .iter()
        .map(|pred| {
            sent.iter()
                .position(pred)
                .unwrap_or_else(|| panic!("{:?}", sent.iter().map(|p| p.0).collect::<Vec<_>>()))
        })
        .collect()
}

#[test]
fn port_drains_outbox_before_hurt() {
    let (mut state, storage, channel, alex_client) = ready(|_| {});
    let bravo_client = second_player(&mut state, &storage, &channel);
    let at = state.players[&1].pos();
    let arrow = arrow(&mut state, Vec3::new(at.x + 2.0, at.y + 1.0, at.z));
    let alex = ready_to_hurt(&mut state);
    clear(&alex_client);
    clear(&bravo_client);
    let before = sound_id("minecraft:block.stone.hit");
    let hit_sound = sound_id("minecraft:entity.arrow.hit");
    let hurt_sound = sound_id("minecraft:entity.player.hurt");
    let outcome = {
        let (mut world, mut players) = state.entity_phase_parts();
        // Something an earlier entity did this phase.
        world.context().events.entities.push(EntityEvent::Sound {
            sound: before,
            source: SoundSource::Neutral,
            pos: at,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
        let outcome = players.hurt(
            &mut world,
            alex,
            &arrow_hit(arrow, 2.0, HitKnockback::Direction { x: -1.0, z: 0.0 }),
        );
        // What the arrow does after the hurt (X1 S4; the game event goes to the owner, here
        // the victim itself for the order).
        let outbox = &mut world.context().events.entities;
        outbox.push(EntityEvent::GameEventTo {
            player: alex,
            event: 6,
            value: 0.0,
        });
        outbox.push(EntityEvent::Sound {
            sound: hit_sound,
            source: SoundSource::Neutral,
            pos: at,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
        world
            .context()
            .entities
            .remove(arrow, RemovalReason::Discarded);
        world.context().events.entities.push(EntityEvent::Removed {
            id: arrow,
            reason: RemovalReason::Discarded,
        });
        outcome
    };
    assert!(outcome.hurt);
    state.drain_entity_events();
    assert_eq!(state.players[&1].living().health, 18.0);

    let sound =
        |id: u32| move |(k, b): &Sent| *k == cb::SOUND && sound_of(b) == i32::try_from(id).unwrap();
    let kind = |id: i32| move |(k, _): &Sent| *k == id;
    // The watcher: the earlier sound, `damage_event`, the hurt sound, the hit sound, the
    // removal.
    let order = positions(
        &bravo_client,
        &[
            &sound(before),
            &kind(cb::DAMAGE_EVENT),
            &sound(hurt_sound),
            &sound(hit_sound),
            &kind(cb::REMOVE_ENTITIES),
        ],
    );
    assert!(order.is_sorted(), "{order:?}");
    // The victim: Paper's `max_health` snapshot before its `damage_event`, the hurt camera,
    // then the owner's game event (here the victim's), the hit sound and the removal; it does
    // not hear its own hurt sound.
    let order = positions(
        &alex_client,
        &[
            &sound(before),
            &kind(cb::UPDATE_ATTRIBUTES),
            &kind(cb::DAMAGE_EVENT),
            &kind(cb::HURT_ANIMATION),
            &kind(cb::GAME_EVENT),
            &sound(hit_sound),
            &kind(cb::REMOVE_ENTITIES),
        ],
    );
    assert!(order.is_sorted(), "{order:?}");
}

#[test]
fn port_hurt_with_projectile_knockback() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let arrow = arrow(&mut state, Vec3::new(at.x - 2.0, at.y + 1.0, at.z));
    // The arrow's direction: `(x, z)` = (−1, 0) pushes the victim towards +x, whatever the
    // arrow's position (it lies to the west).
    let alex = ready_to_hurt(&mut state);
    {
        let (mut world, mut players) = state.entity_phase_parts();
        let hit = arrow_hit(arrow, 2.0, HitKnockback::Direction { x: -1.0, z: 0.0 });
        assert!(players.hurt(&mut world, alex, &hit).hurt);
    }
    let pushed = state.players[&1].vitals().body.motion;
    assert!(pushed.x > 0.3 && pushed.z == 0.0, "{pushed:?}");
    assert!(state.players[&1].vitals().body.sync_motion);

    // No knockback: the motion stays.
    state.players.get_mut(&1).unwrap().vitals_mut().body.motion = Vec3::ZERO;
    let alex = ready_to_hurt(&mut state);
    {
        let (mut world, mut players) = state.entity_phase_parts();
        let hit = arrow_hit(arrow, 2.0, HitKnockback::None);
        assert!(players.hurt(&mut world, alex, &hit).hurt);
    }
    assert_eq!(state.players[&1].vitals().body.motion, Vec3::ZERO);

    // A missing player refuses.
    let (mut world, mut players) = state.entity_phase_parts();
    let hit = arrow_hit(arrow, 2.0, HitKnockback::FromSource);
    assert!(!players.hurt(&mut world, alex + 100, &hit).hurt);
    assert!(players.living(alex + 100).is_none());
    let living = players.living(alex).unwrap();
    assert!(living.alive && !living.creative && !living.spectator);
    assert_eq!(living.eyes.y, living.feet.y + f64::from(1.62_f32));
    // M11b: the health after the two hits and no effects (a witch reads both).
    assert!(
        living.health > 0.0 && living.health < 20.0,
        "{}",
        living.health
    );
    assert!(living.effects.is_empty());
}

#[test]
fn port_vehicle_link_reads_back_at_once_without_packets() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let alex = state.players[&1].entity_id();
    clear(&recorder);
    {
        let (mut world, mut players) = state.entity_phase_parts();
        // Something an earlier entity queued: the link write must not drain it.
        world
            .context()
            .events
            .entities
            .push(EntityEvent::MotionSync { id: alex });
        assert_eq!(players.vehicle(alex), None, "defaults to None");
        players.set_vehicle(alex, Some(42));
        assert_eq!(
            players.vehicle(alex),
            Some(42),
            "immediate read-after-write"
        );
        players.set_vehicle(alex, None);
        assert_eq!(players.vehicle(alex), None);
        players.set_vehicle(alex, Some(43));
        players.set_vehicle(alex + 100, Some(1));
        assert_eq!(
            players.vehicle(alex + 100),
            None,
            "unknown players are ignored"
        );
        assert_eq!(
            world.context_ref().events.entities.events().len(),
            1,
            "the outbox is untouched"
        );
    }
    assert!(packets(&recorder).is_empty(), "no packet side effects");
    assert_eq!(
        state.players[&1].vehicle(),
        Some(43),
        "stored on the player, not the port"
    );
    {
        let (_world, players) = state.entity_phase_parts();
        assert_eq!(
            players.vehicle(alex),
            Some(43),
            "a later port reads it back"
        );
    }
}

#[test]
fn port_death_runs_in_the_drain() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let arrow = arrow(&mut state, Vec3::new(at.x + 2.0, at.y + 1.0, at.z));
    let alex = ready_to_hurt(&mut state);
    clear(&recorder);
    {
        let (mut world, mut players) = state.entity_phase_parts();
        let outcome = players.hurt(
            &mut world,
            alex,
            &arrow_hit(arrow, 100.0, HitKnockback::FromSource),
        );
        assert!(outcome.hurt && outcome.died);
        // What the arrow does after the hurt follows the death.
        world.context().events.entities.push(EntityEvent::Removed {
            id: arrow,
            reason: RemovalReason::Discarded,
        });
    }
    // Not dead yet: the death waits in the outbox, at the hurt's place, with its source.
    assert!(!state.players[&1].living().dead);
    let queued = state
        .block_changes
        .context
        .events
        .entities
        .events()
        .to_vec();
    let died = queued
        .iter()
        .position(|e| {
            matches!(
                e,
                EntityEvent::PlayerDied { target, source, silent: false }
                    if *target == alex && source.kind == "minecraft:arrow"
            )
        })
        .expect("the death queued");
    let removed = queued
        .iter()
        .position(|e| matches!(e, EntityEvent::Removed { id, .. } if *id == arrow))
        .unwrap();
    assert!(died < removed, "{queued:?}");
    state.drain_entity_events();
    assert!(state.players[&1].living().dead);
    let sent = packets(&recorder);
    let kill = sent
        .iter()
        .position(|(k, _)| *k == cb::PLAYER_COMBAT_KILL)
        .expect("player_combat_kill");
    let removal = sent
        .iter()
        .position(|(k, _)| *k == cb::REMOVE_ENTITIES)
        .expect("remove_entities");
    assert!(kill < removal);
}

#[test]
fn port_teleport_and_effects() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let alex = state.players[&1].entity_id();
    let to = Vec3::new(3.5, -55.0, 2.5);
    {
        let player = state.players.get_mut(&1).unwrap();
        player.living_mut().fall_distance = 4.0;
        // A moving owner: the pearl's teleport zeroes the motion (vanilla's transition has
        // `Vec3.ZERO` and only the rotation relatives).
        player.vitals_mut().body.motion = Vec3::new(0.3, -0.5, 0.2);
    }
    clear(&recorder);
    let strength = effect_id("minecraft:strength");
    {
        let (mut world, mut players) = state.entity_phase_parts();
        players.apply(
            &mut world,
            alex,
            PlayerChange::Teleport {
                pos: to,
                keep_rotation: true,
                keep_delta: false,
            },
        );
        // The proxy follows at once.
        assert_eq!(
            world
                .context_ref()
                .entities
                .players_in(&[3.0, -55.0, 2.0, 4.0, -54.0, 3.0]),
            [alex]
        );
        players.apply(
            &mut world,
            alex,
            PlayerChange::AddEffect {
                effect: MobEffectInstance::new(strength, 200, 1),
                source: None,
            },
        );
        players.apply(&mut world, alex, PlayerChange::AddArrow);
        players.apply(&mut world, alex, PlayerChange::AddStinger);
        players.apply(&mut world, alex, PlayerChange::Ignite { seconds: 5.0 });
        players.apply(
            &mut world,
            alex,
            PlayerChange::SetImpulse {
                impact: Vec3::new(1.0, 2.0, 3.0),
            },
        );
    }
    let player = &state.players[&1];
    assert_eq!(player.pos(), to);
    assert_eq!(player.vitals().body.motion, Vec3::ZERO);
    let living = player.living();
    assert_eq!(living.fall_distance, 0.0);
    assert_eq!(living.arrow_count, 1);
    assert_eq!(living.stinger_count, 1);
    assert!(living.fire_ticks >= 100);
    assert_eq!(living.impulse.impact, Some(Vec3::new(1.0, 2.0, 3.0)));
    assert!(living.effects.get(strength).is_some());

    let sent = packets(&recorder);
    let position: PlayerPosition = sent
        .iter()
        .find(|(k, _)| *k == cb::PLAYER_POSITION)
        .map(|(_, b)| decode(b))
        .expect("player_position");
    assert_eq!((position.x, position.y, position.z), (to.x, to.y, to.z));
    // Only the rotation is relative: the zero delta replaces the client's motion.
    assert_eq!(position.relative, relative::X_ROT | relative::Y_ROT);
    assert_eq!(
        (position.delta_x, position.delta_y, position.delta_z),
        (0.0, 0.0, 0.0)
    );
    // A rocket's boost: the server-side motion only, nothing marked for a sync.
    {
        let player = state.players.get_mut(&1).unwrap();
        let body = &mut player.vitals_mut().body;
        body.sync_motion = false;
        body.hurt_marked = false;
    }
    let boosted = Vec3::new(0.1, 0.2, 0.9);
    {
        let (mut world, mut players) = state.entity_phase_parts();
        players.apply(&mut world, alex, PlayerChange::SetMotion(boosted));
    }
    let body = &state.players[&1].vitals().body;
    assert_eq!(body.motion, boosted);
    assert!(!body.sync_motion && !body.hurt_marked);
    let effect: UpdateMobEffect = sent
        .iter()
        .find(|(k, _)| *k == cb::UPDATE_MOB_EFFECT)
        .map(|(_, b)| decode(b))
        .expect("update_mob_effect");
    assert_eq!(effect.entity_id.0, alex);
    assert_eq!(effect.amplifier.0, 1);
}
