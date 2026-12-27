//! The explosion's packets (M10 design D20, S2): `explode` fields per player and its place
//! between the explosion's spawns and the source's `remove_entities`; M10b's visuals (B28),
//! the impulse context of the players reached (B29) and redirected owners.

use std::time::Instant;

use plank_game::world::BlockWorld;
use plank_game::world::explosion::{ExplosionOutcome, ExplosionVisuals};
use plank_game::world::flags::UpdateFlags;
use plank_nbt::Compound;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::SoundEventRef;
use plank_protocol::packets::play::{AddEntityMotion, Explode, ParticleOptions, RemoveEntities};
use plank_protocol::types::LpVec3;
use plank_types::{BlockPos, Vec3};

use super::super::tests::{decode, packets, ready};

fn explodes(sent: &[(i32, Vec<u8>)]) -> Vec<Explode> {
    sent.iter()
        .filter(|(kind, _)| *kind == cb::EXPLODE)
        .map(|(_, body)| decode::<Explode>(body))
        .collect()
}

/// A silent source sounds nothing in 26.4 (no sound field) while 26.3 keeps the sound with
/// its play flag false.
#[test]
fn a_silent_source_sends_no_sound_in_26_4() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    recorder.0.lock().unwrap().clear();
    state.send_explosion(&ExplosionOutcome {
        center: at,
        radius: 1.5,
        interacts_with_blocks: true,
        silent: true,
        visuals: ExplosionVisuals::DEFAULT,
        ..ExplosionOutcome::default()
    });
    let sent = packets(&recorder);
    let body = &sent
        .iter()
        .find(|(kind, _)| *kind == cb::EXPLODE)
        .expect("an explode packet")
        .1;
    // The in-process form is 26.3's: the sound is there, not played.
    let old = decode::<Explode>(body);
    assert!(old.explosion_sound.is_some());
    assert!(!old.play_sound);
    // 26.4: the sound option is absent.
    let adapter = plank_protocol::version::VersionAdapter::new(plank_data::GameVersion::V26_4);
    let mut full = Vec::new();
    plank_protocol::Encode::encode(&plank_protocol::types::VarInt(cb::EXPLODE), &mut full).unwrap();
    full.extend_from_slice(body);
    let translated = adapter
        .clientbound(plank_protocol::State::Play, &full)
        .unwrap();
    let (_, modern_body) = plank_protocol::frame::split_packet_id(&translated).unwrap();
    let modern = plank_protocol::types::with_stack_decode_version(
        Some(plank_data::GameVersion::V26_4),
        || plank_protocol::decode_exact::<Explode>(modern_body),
    )
    .unwrap();
    assert_eq!(modern.explosion_sound, None);
}

/// 26.4 sends the impulse as `add_entity_motion` to the pushed player before the explode
/// packet; 26.3 has no such packet and keeps the knockback in explode.
#[test]
fn a_26_4_explosion_sends_add_entity_motion() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let me = state.players[&1].entity_id();
    let outcome = ExplosionOutcome {
        center: at,
        radius: 1.5,
        knockback: vec![(me, Vec3::new(0.5, 0.25, 0.0))],
        motions: vec![(me, me, Vec3::new(0.5, 0.25, 0.0))],
        interacts_with_blocks: true,
        ..ExplosionOutcome::default()
    };
    let motions = |sent: &[(i32, Vec<u8>)]| -> Vec<AddEntityMotion> {
        sent.iter()
            .filter(|(kind, _)| *kind == cb::ADD_ENTITY_MOTION)
            .map(|(_, body)| decode::<AddEntityMotion>(body))
            .collect()
    };
    // 26.3: none.
    recorder.0.lock().unwrap().clear();
    state.send_explosion(&outcome);
    let sent = packets(&recorder);
    assert!(motions(&sent).is_empty(), "{sent:?}");
    // 26.4: one, to the pushed player, before the explode packet.
    recorder.0.lock().unwrap().clear();
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        state.send_explosion(&outcome);
    });
    let sent = packets(&recorder);
    let motions = motions(&sent);
    assert_eq!(motions.len(), 1, "{sent:?}");
    assert_eq!(motions[0].entity_id.0, me);
    let expected = LpVec3(Vec3::new(0.5, 0.25, 0.0)).0;
    assert!(
        (motions[0].impulse.0.x - expected.x).abs() < 0.01,
        "{:?}",
        motions[0].impulse
    );
    let motion_at = sent
        .iter()
        .position(|(kind, _)| *kind == cb::ADD_ENTITY_MOTION)
        .unwrap();
    let explode_at = sent
        .iter()
        .position(|(kind, _)| *kind == cb::EXPLODE)
        .unwrap();
    assert!(motion_at < explode_at, "{sent:?}");
}

/// The impulse of a pushed entity goes out whatever the `explode` packet's range (26.4): a
/// player 70 blocks from the centre of a radius-40 blast gets its `add_entity_motion` and no
/// `explode`; 26.3 has no motion packet.
#[test]
fn add_entity_motion_ignores_the_explode_range() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let me = state.players[&1].entity_id();
    let center = Vec3::new(at.x + 70.0, at.y, at.z);
    let outcome = ExplosionOutcome {
        center,
        radius: 40.0,
        motions: vec![(me, me, Vec3::new(0.0, 0.125, 0.0))],
        ..ExplosionOutcome::default()
    };
    recorder.0.lock().unwrap().clear();
    state.send_explosion(&outcome);
    let sent = packets(&recorder);
    assert!(
        !sent.iter().any(|(kind, _)| *kind == cb::ADD_ENTITY_MOTION),
        "{sent:?}"
    );
    assert!(
        !sent.iter().any(|(kind, _)| *kind == cb::EXPLODE),
        "{sent:?}"
    );
    recorder.0.lock().unwrap().clear();
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        state.send_explosion(&outcome);
    });
    let sent = packets(&recorder);
    assert_eq!(
        sent.iter()
            .filter(|(kind, _)| *kind == cb::ADD_ENTITY_MOTION)
            .count(),
        1,
        "{sent:?}"
    );
    assert!(
        !sent.iter().any(|(kind, _)| *kind == cb::EXPLODE),
        "{sent:?}"
    );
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
        Some(ParticleOptions::EXPLOSION_EMITTER)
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
        ..ExplosionOutcome::default()
    });
    let packet = &explodes(&packets(&recorder))[0];
    assert_eq!(packet.player_knockback, Some(Vec3::ZERO));
    assert_eq!(packet.block_count, 1);
    assert_eq!(packet.explosion_particle, Some(ParticleOptions::EXPLOSION));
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

/// B28: the packet's particle, sound and block-particle list come from the outcome's visuals;
/// M10's visuals give M10's packet (`explosion` / `explosion_emitter`, `entity.generic.explode`
/// 703, `poof` and `smoke`).
#[test]
fn explode_packet_visuals_from_outcome() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let at = state.players[&1].pos();
    let send = |state: &mut super::super::super::ServerState, radius: f32, visuals| {
        recorder.0.lock().unwrap().clear();
        state.send_explosion(&ExplosionOutcome {
            center: at,
            radius,
            interacts_with_blocks: true,
            visuals,
            ..ExplosionOutcome::default()
        });
        explodes(&packets(&recorder)).pop().unwrap()
    };
    // M10's packet, small and large.
    let small = send(&mut state, 1.5, ExplosionVisuals::DEFAULT);
    assert_eq!(small.explosion_particle, Some(ParticleOptions::EXPLOSION));
    let generic_explode = i32::try_from(
        plank_items::registry::id_of("minecraft:sound_event", "minecraft:entity.generic.explode")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        small.explosion_sound,
        Some(SoundEventRef::Registry(generic_explode))
    );
    assert_eq!(
        small.block_particles,
        Explode::default_block_particles().to_vec()
    );
    let large = send(&mut state, 4.0, ExplosionVisuals::DEFAULT);
    assert_eq!(
        large.explosion_particle,
        Some(ParticleOptions::EXPLOSION_EMITTER)
    );
    let m10 = Explode::new(at, 4.0, 0, None, ParticleOptions::EXPLOSION_EMITTER);
    assert_eq!(large, m10);
    // A wind charge's burst (X1 S7): `gust_emitter_small`, `entity.wind_charge.wind_burst`, [].
    let wind = send(&mut state, 1.2, ExplosionVisuals::WIND);
    assert_eq!(
        wind.explosion_particle,
        Some(ParticleOptions::Simple(
            plank_protocol::packets::play::particles::particle_type::GUST_EMITTER_SMALL
        ))
    );
    let wind_burst = plank_items::registry::id_of(
        "minecraft:sound_event",
        "minecraft:entity.wind_charge.wind_burst",
    )
    .unwrap();
    assert_eq!(
        wind.explosion_sound,
        Some(SoundEventRef::Registry(i32::try_from(wind_burst).unwrap()))
    );
    assert!(wind.block_particles.is_empty());
    // Wind Burst's radius 3.5: the large gust emitter.
    let burst = send(&mut state, 3.5, ExplosionVisuals::WIND);
    assert_eq!(
        burst.explosion_particle,
        Some(ParticleOptions::Simple(
            plank_protocol::packets::play::particles::particle_type::GUST_EMITTER_LARGE
        ))
    );
    // The breeze visuals' sound.
    let breeze = send(&mut state, 4.0, ExplosionVisuals::BREEZE);
    let breeze_burst = plank_items::registry::id_of(
        "minecraft:sound_event",
        "minecraft:entity.breeze.wind_burst",
    )
    .unwrap();
    assert_eq!(
        breeze.explosion_sound,
        Some(SoundEventRef::Registry(
            i32::try_from(breeze_burst).unwrap()
        ))
    );
    // The packet bodies decode back (the gust particles are option-less).
    assert!(plank_protocol::encode_packet(&wind).is_ok());
}

/// B29: a wind charge's explosion sets the impact of every player it reached to its position
/// then, with a grace of at least 40; any other explosion zeroes the grace and keeps the
/// impact; a redirected projectile gets the player's UUID as its owner.
#[test]
fn wind_charge_sets_impulse_on_players() {
    use plank_game::living::impulse::IMPACT_GRACE;

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let me = state.players[&1].entity_id();
    let at = Vec3::new(3.0, 70.0, -2.0);
    state.send_explosion(&ExplosionOutcome {
        center: at,
        radius: 1.2,
        hit_players: vec![(me, at)],
        sets_impulse: true,
        visuals: ExplosionVisuals::WIND,
        ..ExplosionOutcome::default()
    });
    let impulse = state.players[&1].living().impulse;
    assert_eq!(impulse.impact, Some(at));
    assert_eq!(impulse.grace, IMPACT_GRACE);
    // A longer grace is kept (`applyPostImpulseGraceTime` takes the larger).
    state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .impulse
        .grace = 55;
    let later = Vec3::new(3.0, 72.0, -2.0);
    state.send_explosion(&ExplosionOutcome {
        center: later,
        radius: 1.2,
        hit_players: vec![(me, later)],
        sets_impulse: true,
        ..ExplosionOutcome::default()
    });
    let impulse = state.players[&1].living().impulse;
    assert_eq!((impulse.impact, impulse.grace), (Some(later), 55));
    // A TNT's explosion: the grace goes to 0, the impact stays.
    state.send_explosion(&ExplosionOutcome {
        center: later,
        radius: 4.0,
        hit_players: vec![(me, later)],
        ..ExplosionOutcome::default()
    });
    let impulse = state.players[&1].living().impulse;
    assert_eq!((impulse.impact, impulse.grace), (Some(later), 0));
    // A wind charge redirected to the player: its UUID becomes the owner; the player's
    // context is untouched (not reached).
    let player_pos = state.players[&1].pos();
    let id = {
        use plank_game::entity::projectile::Projectile;
        use plank_game::entity::{Entity, EntityBase, EntityKind, types};
        let type_id = types::type_id("minecraft:wind_charge").unwrap();
        let info = types::info(type_id).unwrap();
        let entity = Entity {
            base: EntityBase::new(
                state.block_changes.context.entity_ids.next(),
                5,
                type_id,
                player_pos,
                info.width,
                info.height,
            ),
            kind: EntityKind::Projectile(Box::new(
                Projectile::for_type("minecraft:wind_charge").unwrap(),
            )),
        };
        state.block_changes.context.entities.add(entity)
    };
    state.send_explosion(&ExplosionOutcome {
        center: player_pos,
        radius: 4.0,
        redirected_to_players: vec![(id, me)],
        ..ExplosionOutcome::default()
    });
    let owner = match &state.block_changes.context.entities.get(id).unwrap().kind {
        plank_game::entity::EntityKind::Projectile(projectile) => projectile.common.owner,
        other => panic!("{other:?}"),
    };
    assert_eq!(owner, Some(state.players[&1].uuid().as_u128()));
    let impulse = state.players[&1].living().impulse;
    assert_eq!((impulse.impact, impulse.grace), (Some(later), 0));
}

/// M10b B42 (X2 S14's explosion case): a raised shield facing a TNT blocks its explosion
/// fully (no health lost, no `damage_event`, the shield charged) while the `explode`
/// packet's knockback stays; the TNT has left the store when the player's hurt is drained,
/// so the angle comes from the position its damage source carries. Facing away, the blast
/// goes through.
#[test]
fn shield_facing_tnt_blocks_explosion() {
    use plank_game::interaction::item_use::LONG_USE;
    use plank_game::interaction::place_context::Hand;
    use plank_items::{ItemId, ItemSlot, ItemStack};
    use plank_protocol::packets::play::relative;

    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    // Yaw 0 looks towards +z: the TNT two blocks in front, at the player's feet height.
    let blast = |state: &mut super::super::super::ServerState, yaw: f32| {
        let feet = state.players[&1].pos();
        let player = state.players.get_mut(&1).unwrap();
        player.command_teleport(
            Vec3::ZERO,
            yaw,
            0.0,
            relative::X | relative::Y | relative::Z,
        );
        let shield = ItemStack::of(ItemId::from_name("minecraft:shield").unwrap(), 1);
        player
            .inventory_mut()
            .items
            .set(40, ItemSlot::from_stack(shield.clone()));
        let living = player.living_mut();
        living.invulnerable_time = 0;
        living.last_hurt = 0.0;
        living.damage_cooldown = 0;
        living.health = 20.0;
        living.use_state.stop();
        living.use_state.start(Hand::Off, shield, LONG_USE);
        living.use_state.remaining = LONG_USE - 10;
        let at = Vec3::new(feet.x, feet.y, feet.z + 2.0);
        let nbt = Compound::new().with("fuse", 1_i16).with("NoGravity", true);
        state
            .summon_entity("minecraft:tnt", at, Some(&nbt))
            .unwrap();
        recorder.0.lock().unwrap().clear();
        state.tick(Instant::now());
        packets(&recorder)
    };
    let off_hand_damage = |state: &super::super::super::ServerState| {
        state.players[&1]
            .inventory()
            .items
            .equipment_slot(plank_items::components::equippable::EquipmentSlot::Offhand)
            .stack()
            .map_or(0, ItemStack::damage)
    };

    let sent = blast(&mut state, 0.0);
    assert_eq!(state.players[&1].living().health, 20.0);
    assert!(off_hand_damage(&state) > 0, "the shield charged");
    assert!(
        !sent.iter().any(|(kind, _)| *kind == cb::DAMAGE_EVENT),
        "a full block sends no damage_event"
    );
    let packet = &explodes(&sent)[0];
    assert!(
        packet.player_knockback.is_some_and(|k| k != Vec3::ZERO),
        "the explosion's knockback stays: {packet:?}"
    );

    // Facing away (yaw 180): the TNT is behind, the blast hurts.
    let sent = blast(&mut state, 180.0);
    assert!(state.players[&1].living().health < 20.0);
    assert!(sent.iter().any(|(kind, _)| *kind == cb::DAMAGE_EVENT));
}

/// The same for every other blast whose source leaves the store before the player's hurt is
/// applied: a fireball, a wither skull and a TNT minecart that go off in front of a raised
/// shield are blocked like a TNT (the source stays where its entity was, even once the
/// entity is gone), and hurt a player who looks away. The TNT is the control.
#[test]
fn a_shield_stops_every_blast_in_front_of_it() {
    use plank_game::interaction::item_use::LONG_USE;
    use plank_game::interaction::place_context::Hand;
    use plank_items::{ItemId, ItemSlot, ItemStack};
    use plank_nbt::Tag;
    use plank_protocol::packets::play::relative;

    let down = || Tag::List(vec![Tag::Double(0.0), Tag::Double(-1.0), Tag::Double(0.0)]);
    let falling = || {
        Compound::new()
            .with("Motion", down())
            .with("acceleration_power", 0.0_f64)
    };
    // The entity, its data, and how far in front and above the player's feet it starts.
    let sources = [
        (
            "minecraft:tnt",
            Compound::new().with("fuse", 1_i16).with("NoGravity", true),
            2.0,
            0.0,
        ),
        ("minecraft:fireball", falling(), 1.3, 0.5),
        ("minecraft:wither_skull", falling(), 1.3, 0.5),
        (
            "minecraft:tnt_minecart",
            Compound::new().with("fuse", 1_i32),
            2.0,
            0.0,
        ),
    ];
    let mut wrong = Vec::new();
    for (kind, nbt, ahead, above) in sources {
        for (yaw, facing) in [(0.0, true), (180.0, false)] {
            let (mut state, _storage, _channel, recorder) = ready(|_| {});
            let feet = state.players[&1].pos();
            let player = state.players.get_mut(&1).unwrap();
            player.command_teleport(
                Vec3::ZERO,
                yaw,
                0.0,
                relative::X | relative::Y | relative::Z,
            );
            let shield = ItemStack::of(ItemId::from_name("minecraft:shield").unwrap(), 1);
            player
                .inventory_mut()
                .items
                .set(40, ItemSlot::from_stack(shield.clone()));
            let living = player.living_mut();
            living.invulnerable_time = 0;
            living.last_hurt = 0.0;
            living.damage_cooldown = 0;
            living.health = 20.0;
            living.use_state.stop();
            living.use_state.start(Hand::Off, shield, LONG_USE);
            living.use_state.remaining = LONG_USE - 10;
            let at = Vec3::new(feet.x, feet.y + above, feet.z + ahead);
            // Ground for the two that fly down.
            #[allow(clippy::cast_possible_truncation, reason = "small coordinates")]
            let ground = BlockPos::new(
                at.x.floor() as i32,
                feet.y.floor() as i32 - 1,
                at.z.floor() as i32,
            );
            state.level_blocks().set_block_default(
                ground,
                plank_data::blocks::default_state("minecraft:stone").unwrap(),
                UpdateFlags::ALL,
            );
            state.summon_entity(kind, at, Some(&nbt)).unwrap();
            recorder.0.lock().unwrap().clear();
            let mut blasts = 0;
            for _ in 0..5 {
                state.tick(Instant::now());
                blasts = explodes(&packets(&recorder)).len();
                if blasts > 0 {
                    break;
                }
            }
            if blasts != 1 {
                wrong.push(format!("{kind}: {blasts} blasts"));
                continue;
            }
            let health = state.players[&1].living().health;
            if (health >= 20.0) != facing {
                let side = if facing { "in front" } else { "behind" };
                wrong.push(format!("{kind} {side}: health {health}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Who holds the shield and how the blast in front of them is set off.
struct Blast {
    name: &'static str,
    kind: &'static str,
    /// The player is the projectile's owner.
    owned: bool,
    /// What sets a cart off; `None` leaves the fuse its data gave.
    cart: Option<CartSetOff>,
}

#[derive(Clone, Copy)]
enum CartSetOff {
    /// A player's blow on a rolling cart.
    Blow,
    /// Its own burning.
    Burning,
    /// A fall or a crash at speed (`explode` with the squared speed).
    Fall,
}

/// Sets the summoned cart `id` off as `how` says, player 1 giving the blow.
fn set_off(state: &mut super::super::super::ServerState, id: i32, how: CartSetOff) {
    use plank_game::entity::EntityRef;
    use plank_game::entity::vehicle::tnt_minecart;
    use plank_game::living::damage::DamageSource;

    let roll = |state: &mut super::super::super::ServerState, motion: Vec3| {
        let cart = state.block_changes.context.entities.get_mut(id);
        cart.expect("the cart").base.motion = motion;
    };
    match how {
        CartSetOff::Blow => {
            let me = EntityRef::Player(state.players[&1].entity_id());
            let blow = DamageSource {
                direct: Some(me),
                causing: Some(me),
                ..DamageSource::of("minecraft:player_attack")
            };
            roll(state, Vec3::new(0.2, 0.0, 0.0));
            tnt_minecart::destroy(&mut state.level_blocks(), id, &blow);
            roll(state, Vec3::ZERO);
        }
        CartSetOff::Burning => {
            let burning = DamageSource::of("minecraft:on_fire");
            tnt_minecart::destroy(&mut state.level_blocks(), id, &burning);
        }
        CartSetOff::Fall => tnt_minecart::explode(&mut state.level_blocks(), id, 1.0),
    }
}

/// The player's health and the shield's wear after `blast`, the shield raised in `hand`
/// (none without one) and the player looking at `yaw` (0 faces the blast). Fails unless the
/// blast really happened.
fn after_blast(
    blast: &Blast,
    hand: Option<plank_game::interaction::place_context::Hand>,
    yaw: f32,
) -> (f32, i32) {
    use plank_game::interaction::item_use::LONG_USE;
    use plank_game::interaction::place_context::Hand;
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::{ItemId, ItemSlot, ItemStack};
    use plank_nbt::Tag;
    use plank_protocol::packets::play::relative;

    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let feet = state.players[&1].pos();
    let uuid = state.players[&1].uuid().as_u128();
    let player = state.players.get_mut(&1).unwrap();
    player.command_teleport(
        Vec3::ZERO,
        yaw,
        0.0,
        relative::X | relative::Y | relative::Z,
    );
    let living = player.living_mut();
    living.invulnerable_time = 0;
    living.health = 20.0;
    let worn = match hand {
        Some(Hand::Main) | None => EquipmentSlot::Mainhand,
        Some(Hand::Off) => EquipmentSlot::Offhand,
    };
    if let Some(hand) = hand {
        let shield = ItemStack::of(ItemId::from_name("minecraft:shield").unwrap(), 1);
        let slot = if hand == Hand::Main { 0 } else { 40 };
        player
            .inventory_mut()
            .items
            .set(slot, ItemSlot::from_stack(shield.clone()));
        let living = player.living_mut();
        living.use_state.start(hand, shield, LONG_USE);
        living.use_state.remaining = LONG_USE - 10;
    }

    let mut nbt = Compound::new();
    let (ahead, above) = if blast.cart.is_some() || blast.kind == "minecraft:tnt_minecart" {
        nbt = nbt.with("NoGravity", true);
        if blast.cart.is_none() {
            nbt = nbt.with("fuse", 1_i32);
        }
        (2.0, 0.0)
    } else {
        let down = vec![Tag::Double(0.0), Tag::Double(-1.0), Tag::Double(0.0)];
        nbt = nbt
            .with("Motion", Tag::List(down))
            .with("acceleration_power", 0.0_f64);
        (1.3, 0.5)
    };
    if blast.owned {
        #[allow(clippy::cast_possible_truncation, reason = "the UUID's four halves")]
        let words: Vec<i32> = (0..4)
            .map(|word| (uuid >> (96 - 32 * word)) as i32)
            .collect();
        nbt = nbt.with("Owner", Tag::IntArray(words));
    }
    let at = Vec3::new(feet.x, feet.y + above, feet.z + ahead);
    // A block under the blast: what flies down has something to hit, what rests has a floor.
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let under = BlockPos::new(floor(at.x), floor(feet.y) - 1, floor(at.z));
    state
        .level_blocks()
        .set_block_default(under, stone, UpdateFlags::CLIENTS);
    let id = state.summon_entity(blast.kind, at, Some(&nbt)).unwrap();
    recorder.0.lock().unwrap().clear();
    if let Some(how) = blast.cart {
        set_off(&mut state, id, how);
    }
    let mut blasts = explodes(&packets(&recorder)).len();
    for _ in 0..45 {
        if blasts > 0 {
            break;
        }
        state.tick(Instant::now());
        blasts = explodes(&packets(&recorder)).len();
    }
    // A blast from outside the tick leaves its hurt for the next one.
    state.tick(Instant::now());
    let total = explodes(&packets(&recorder)).len();
    assert_eq!(total, 1, "{}", blast.name);
    let player = &state.players[&1];
    let wear = player
        .inventory()
        .items
        .equipment_slot(worn)
        .stack()
        .map_or(0, ItemStack::damage);
    (player.living().health, wear)
}

/// The block coordinate of `value`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "block coordinates near spawn"
)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

/// Every blast whose source is gone when the player's hurt is applied, with the shield in
/// either hand: blocked and charging the shield from the front, taken from behind.
#[test]
fn a_shield_in_either_hand_stops_a_blast_from_the_front_only() {
    use plank_game::interaction::place_context::Hand;

    let case = |name, kind, owned, cart| Blast {
        name,
        kind,
        owned,
        cart,
    };
    let cart = "minecraft:tnt_minecart";
    let blasts = [
        case("fireball", "minecraft:fireball", false, None),
        case("a player's fireball", "minecraft:fireball", true, None),
        case("wither skull", "minecraft:wither_skull", false, None),
        case("cart by fuse", cart, false, None),
        case("cart by a blow", cart, false, Some(CartSetOff::Blow)),
        case("cart by fire", cart, false, Some(CartSetOff::Burning)),
        case("cart by a fall", cart, false, Some(CartSetOff::Fall)),
    ];
    // The control first: without a shield every one of these blasts happens and hurts.
    for blast in &blasts {
        let (health, _) = after_blast(blast, None, 0.0);
        assert!(health < 20.0, "{}: the control took no damage", blast.name);
    }
    let mut wrong = Vec::new();
    for blast in &blasts {
        for hand in [Hand::Main, Hand::Off] {
            let (health, wear) = after_blast(blast, Some(hand), 0.0);
            if health < 20.0 || wear == 0 {
                wrong.push(format!(
                    "{} {hand:?} in front: health {health}, wear {wear}",
                    blast.name
                ));
            }
            let (health, wear) = after_blast(blast, Some(hand), 180.0);
            if health >= 20.0 || wear != 0 {
                wrong.push(format!(
                    "{} {hand:?} behind: health {health}, wear {wear}",
                    blast.name
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
