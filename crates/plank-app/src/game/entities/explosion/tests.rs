//! The explosion's packets (M10 design D20, S2): `explode` fields per player and its place
//! between the explosion's spawns and the source's `remove_entities`.

use std::time::Instant;

use plank_game::world::explosion::ExplosionOutcome;
use plank_nbt::Compound;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{Explode, ParticleOptions, RemoveEntities};
use plank_types::{BlockPos, Vec3};

use super::super::tests::{decode, packets, ready};

fn explodes(sent: &[(i32, Vec<u8>)]) -> Vec<Explode> {
    sent.iter()
        .filter(|(kind, _)| *kind == cb::EXPLODE)
        .map(|(_, body)| decode::<Explode>(body))
        .collect()
}

#[test]
fn explode_packet_fields_and_order() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    // A TNT with a fuse of 1 hanging in the air 12 blocks above the player.
    let player_pos = state.players[&1].pos();
    let at = Vec3::new(player_pos.x, player_pos.y + 12.0, player_pos.z);
    let nbt = Compound::new().with("fuse", 1_i16).with("NoGravity", true);
    let id = state
        .summon_entity("minecraft:tnt", at, Some(&nbt))
        .unwrap();
    recorder.0.lock().unwrap().clear();
    state.tick(Instant::now());
    let sent = packets(&recorder);
    let explode_at = sent
        .iter()
        .position(|(kind, _)| *kind == cb::EXPLODE)
        .expect("explode sent");
    let removed_at = sent
        .iter()
        .position(|(kind, body)| {
            *kind == cb::REMOVE_ENTITIES
                && decode::<RemoveEntities>(body)
                    .entity_ids
                    .iter()
                    .any(|e| e.0 == id)
        })
        .expect("the TNT removed");
    assert!(explode_at < removed_at, "{sent:?}");
    let packet = &explodes(&sent)[0];
    // The centre: the TNT's position raised by height / 16.
    assert!((packet.center.y - (at.y + f64::from(0.98_f32) * 0.0625)).abs() < 1e-9);
    assert_eq!(packet.radius, 4.0);
    // Only air around it: nothing listed, but the interaction is DESTROY (the emitter).
    assert_eq!(packet.block_count, 0);
    assert_eq!(
        packet.explosion_particle,
        ParticleOptions::EXPLOSION_EMITTER
    );
    // 12 blocks away: beyond 2r, no knockback recorded.
    assert_eq!(packet.player_knockback, None);
    assert!(packet.play_sound);
    assert!(state.block_changes.context.entities.get(id).is_none());

    // A recorded knockback of zero is sent present; others get none; small explosions use the
    // plain particle; a silent source plays no sound.
    let me = state.players[&1].entity_id();
    recorder.0.lock().unwrap().clear();
    state.send_explosion(&ExplosionOutcome {
        center: player_pos,
        radius: 1.5,
        blocks: vec![BlockPos::new(0, 0, 0)],
        knockback: vec![(me, Vec3::ZERO)],
        interacts_with_blocks: true,
        silent: true,
        visuals: plank_game::world::explosion::ExplosionVisuals::DEFAULT,
    });
    let packet = &explodes(&packets(&recorder))[0];
    assert_eq!(packet.player_knockback, Some(Vec3::ZERO));
    assert_eq!(packet.block_count, 1);
    assert_eq!(packet.explosion_particle, ParticleOptions::EXPLOSION);
    assert!(!packet.play_sound);
    // Out of range (64 blocks): nothing.
    recorder.0.lock().unwrap().clear();
    state.send_explosion(&ExplosionOutcome {
        center: Vec3::new(player_pos.x + 64.0, player_pos.y, player_pos.z),
        radius: 4.0,
        ..ExplosionOutcome::default()
    });
    assert!(explodes(&packets(&recorder)).is_empty());
}
