//! The spear's jab, the mace's smash and the redirect in the game loop (M10b design B43–B48;
//! X2 S11, S12): the Attacker (connection 1) at (0.5, -60, 0.5) facing +x, the Victim (2) on
//! its line facing it, the Observer (3) beside the Victim, on a stone floor.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use plank_game::combat::strength::StrengthEvent;
use plank_items::components::records::Enchantments;
use plank_items::registry::{Enchantments as EnchantmentRegistry, Ref};
use plank_items::{ComponentValue, ItemId, ItemStack};
use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::packets::play::{
    self, DamageEvent, Explode, LevelEvent, SetEntityMotion, Sound, SoundEventRef, SwingAnimation,
};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile};

use super::super::super::Inbound;
use super::super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
use super::*;

mod player_sees;

const ATTACKER: ConnectionId = 1;
const VICTIM: ConnectionId = 2;
const OBSERVER: ConnectionId = 3;

fn world_info() -> WorldInfo {
    plank_mojang::testing::install_registries().expect("official server jar");
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Normal,
        false,
    )
}

fn stack(item: &str, enchantments: &[(&str, i32)]) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut stack = ItemStack::of(ItemId::from_name(item).unwrap(), 1);
    if !enchantments.is_empty() {
        let levels: BTreeMap<Ref<EnchantmentRegistry>, i32> = enchantments
            .iter()
            .map(|(name, level)| (Ref::from_name(name).unwrap(), *level))
            .collect();
        stack.set(
            plank_items::ComponentType::ENCHANTMENTS,
            ComponentValue::Enchantments(Arc::new(Enchantments { levels })),
        );
    }
    stack
}

fn decoded<P: plank_protocol::Packet + Decode>(messages: &[Outbound]) -> Vec<P> {
    messages
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?;
                (id.0 == P::ID)
                    .then(|| plank_protocol::decode_exact::<P>(body).ok())
                    .flatten()
            }
            _ => None,
        })
        .collect()
}

fn sound_names(messages: &[Outbound]) -> Vec<String> {
    decoded::<Sound>(messages)
        .into_iter()
        .filter_map(|sound| match sound.sound {
            SoundEventRef::Registry(id) => {
                plank_data::registry::static_registry("minecraft:sound_event")
                    .and_then(|r| r.entry(u32::try_from(id).ok()?))
                    .map(|name| name.trim_start_matches("minecraft:").to_owned())
            }
            SoundEventRef::Direct { .. } => None,
        })
        .collect()
}

struct Arena {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    clients: BTreeMap<ConnectionId, Recorder>,
}

impl Arena {
    /// The three players (the Victim at `victim_x`, the Observer at (2.5, -60, 2.5)); the
    /// Attacker holds `weapon`; strength charged; recordings cleared.
    fn new(weapon: ItemStack, victim_x: f64) -> Self {
        let (mut state, storage, channel) =
            state_full(2, |_| {}, world_info(), |_| {}, test_ports());
        let players = [
            (ATTACKER, "Attacker", "0.5 -60 0.5 -90 0".to_owned()),
            (VICTIM, "Victim", format!("{victim_x} -60 0.5 90 0")),
            (OBSERVER, "Observer", "2.5 -60 2.5 180 0".to_owned()),
        ];
        let mut clients = BTreeMap::new();
        for (connection, name, _) in &players {
            let recorder = Recorder::default();
            state.handle(
                Inbound::Join(JoinRequest {
                    connection: *connection,
                    profile: GameProfile::offline(name),
                    client_info: None,
                    latency_ms: 0,
                    address: None,
                    sink: Box::new(recorder.clone()),
                }),
                Instant::now(),
            );
            pump(&mut state, &storage, &channel);
            state.handle(
                Inbound::Packet {
                    connection: *connection,
                    packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
                },
                Instant::now(),
            );
            state.tick(Instant::now());
            pump(&mut state, &storage, &channel);
            clients.insert(*connection, recorder);
        }
        for (_, name, at) in &players {
            state.handle(
                Inbound::Console {
                    line: format!("tp {name} {at}"),
                },
                Instant::now(),
            );
        }
        state
            .players
            .get_mut(&ATTACKER)
            .unwrap()
            .inventory_mut()
            .items
            .set_stack(0, weapon);
        let mut arena = Self {
            state,
            storage,
            channel,
            clients,
        };
        arena.ticks(3);
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for cx in -1..=1 {
            for cz in -1..=1 {
                if let Some(chunk) = arena.state.world.chunks.get_mut(ChunkPos::new(cx, cz)) {
                    for x in 0..16 {
                        for z in 0..16 {
                            chunk.set_block(x, -61, z, stone);
                        }
                    }
                }
            }
        }
        // The mace recharges in 34 ticks (attack speed 0.6).
        arena.ticks(40);
        for player in arena.state.players.values_mut() {
            let living = player.living_mut();
            living.invulnerable_time = 0;
            living.damage_cooldown = 0;
        }
        arena.take_all();
        arena
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.state.tick(Instant::now());
            pump(&mut self.state, &self.storage, &self.channel);
        }
    }

    fn take(&self, connection: ConnectionId) -> Vec<Outbound> {
        std::mem::take(&mut *self.clients[&connection].0.lock().unwrap())
    }

    fn take_all(&self) {
        for connection in self.clients.keys() {
            self.take(*connection);
        }
    }

    fn id(&self, connection: ConnectionId) -> i32 {
        self.state.players[&connection].entity_id()
    }

    fn health(&self, connection: ConnectionId) -> f32 {
        self.state.players[&connection].living().health
    }

    fn stab(&mut self) {
        self.state.handle(
            Inbound::Packet {
                connection: ATTACKER,
                packet: play::Serverbound::PlayerAction(play::PlayerAction {
                    action: play::PlayerActionKind::Stab,
                    pos: BlockPos::new(0, 0, 0),
                    face: 0,
                    sequence: VarInt(0),
                }),
            },
            Instant::now(),
        );
    }

    fn attack(&mut self, target: i32) {
        self.state.handle(
            Inbound::Packet {
                connection: ATTACKER,
                packet: play::Serverbound::Attack(play::Attack {
                    entity_id: VarInt(target),
                }),
            },
            Instant::now(),
        );
    }

    /// The motions sent for entity `id` in `messages`.
    fn motions(messages: &[Outbound], id: i32) -> Vec<Vec3> {
        decoded::<SetEntityMotion>(messages)
            .into_iter()
            .filter(|m| m.entity_id.0 == id)
            .map(|m| m.velocity.0)
            .collect()
    }
}

#[test]
fn stab_damage_type_spear_and_sounds() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 3.5);
    let (attacker_id, victim_id) = (arena.id(ATTACKER), arena.id(VICTIM));
    arena.stab();
    // X2 S12: iron 3, the spear type, the hit sound to all; the knockback 0.4 to the victim.
    assert_eq!(arena.health(VICTIM), 17.0);
    let attacker = arena.take(ATTACKER);
    let events = decoded::<DamageEvent>(&attacker);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].entity_id.0, victim_id);
    let spear = plank_items::registry::id_of("minecraft:damage_type", "minecraft:spear").unwrap();
    assert_eq!(events[0].source_type.0, i32::try_from(spear).unwrap());
    let sounds = sound_names(&attacker);
    assert!(sounds.contains(&"item.spear.hit".to_owned()), "{sounds:?}");
    assert!(!sounds.contains(&"item.spear.attack".to_owned()));
    assert!(decoded::<SwingAnimation>(&attacker).is_empty());
    let victim = arena.take(VICTIM);
    let knockback = Arena::motions(&victim, victim_id);
    assert_eq!(knockback.len(), 1);
    assert!((knockback[0].x - 0.4).abs() < 1e-3, "{knockback:?}");
    let observer = arena.take(OBSERVER);
    let swings = decoded::<SwingAnimation>(&observer);
    assert!(
        swings
            .iter()
            .any(|s| s.entity_id.0 == attacker_id && s.kind.0 == 2 && s.duration.0 == 19),
        "{swings:?}"
    );
    assert!(sound_names(&observer).contains(&"item.spear.attack".to_owned()));
    // The durability with the next tick.
    arena.ticks(1);
    let weapon = arena.state.players[&ATTACKER].main_hand_stack();
    assert_eq!(weapon.damage(), 1);
}

#[test]
fn stab_miss_sound_and_swing_to_trackers() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 8.5);
    let attacker_id = arena.id(ATTACKER);
    arena.stab();
    assert_eq!(arena.health(VICTIM), 20.0);
    // X2 S12: nothing tells the attacker about a miss; the others get the attack sound and
    // the swing, nobody the hit sound.
    let attacker = arena.take(ATTACKER);
    assert!(sound_names(&attacker).is_empty());
    assert!(decoded::<SwingAnimation>(&attacker).is_empty());
    let observer = arena.take(OBSERVER);
    assert_eq!(sound_names(&observer), ["item.spear.attack"]);
    assert!(
        decoded::<SwingAnimation>(&observer)
            .iter()
            .any(|s| s.entity_id.0 == attacker_id && s.kind.0 == 2)
    );
}

#[test]
fn second_stab_ignored() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 3.5);
    arena.stab();
    assert_eq!(arena.health(VICTIM), 17.0);
    assert_eq!(arena.state.tracking.attack_strength(ATTACKER).ticker, 0);
    for player in arena.state.players.values_mut() {
        player.living_mut().invulnerable_time = 0;
    }
    arena.take_all();
    // Right after: not charged, silently ignored.
    arena.stab();
    assert_eq!(arena.health(VICTIM), 17.0);
    assert!(sound_names(&arena.take(OBSERVER)).is_empty());
}

#[test]
fn punch_before_stab_cancels() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 3.5);
    let state = &mut arena.state;
    state.tracking.punch(ATTACKER, &mut state.players);
    arena.stab();
    assert_eq!(arena.health(VICTIM), 20.0);
    // A recharge lets the jab land again.
    arena.ticks(25);
    arena.stab();
    assert_eq!(arena.health(VICTIM), 17.0);
}

#[test]
fn stab_blocked_keeps_knockback() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 3.5);
    let victim_id = arena.id(VICTIM);
    // The Victim raises a shield (main hand) and keeps it up past the 5-tick delay.
    arena
        .state
        .players
        .get_mut(&VICTIM)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, stack("minecraft:shield", &[]));
    arena.state.handle(
        Inbound::Packet {
            connection: VICTIM,
            packet: play::Serverbound::UseItem(play::UseItem {
                hand: play::InteractionHand::MainHand,
                sequence: VarInt(1),
                yaw: 90.0,
                pitch: 0.0,
            }),
        },
        Instant::now(),
    );
    arena.ticks(8);
    arena.take_all();
    let before = arena.state.players[&VICTIM].vitals().body.motion;
    arena.stab();
    // X2 S12: blocked in full (no health lost), yet the 0.4 knockback is applied; the victim
    // gets no direct motion, its trackers see it at the next pass.
    assert_eq!(arena.health(VICTIM), 20.0);
    let body = &arena.state.players[&VICTIM].vitals().body;
    assert!(body.motion.x > before.x + 0.3, "{:?}", body.motion);
    assert!(!body.hurt_marked);
    assert!(body.sync_motion);
    assert!(Arena::motions(&arena.take(VICTIM), victim_id).is_empty());
    let sounds = sound_names(&arena.take(ATTACKER));
    assert!(
        sounds.contains(&"item.shield.block".to_owned()),
        "{sounds:?}"
    );
    assert!(sounds.contains(&"item.spear.hit".to_owned()), "{sounds:?}");
}

#[test]
fn lunge_impulse_durability_exhaustion() {
    let mut arena = Arena::new(
        stack("minecraft:iron_spear", &[("minecraft:lunge", 2)]),
        8.5,
    );
    let attacker_id = arena.id(ATTACKER);
    let exhaustion = arena.state.players[&ATTACKER].living().food.exhaustion;
    arena.stab();
    // X2 S12: a jab into the air still lunges: the motion at once, the sound to all.
    let attacker = arena.take(ATTACKER);
    let motions = Arena::motions(&attacker, attacker_id);
    assert_eq!(motions.len(), 1);
    assert!((motions[0].x - 0.916).abs() < 1e-3, "{motions:?}");
    assert_eq!(sound_names(&attacker), ["item.spear.lunge_2"]);
    let living = arena.state.players[&ATTACKER].living();
    assert_eq!(living.impulse.grace, 10);
    assert!((living.food.exhaustion - exhaustion - 8.0).abs() < 1e-4);
    arena.ticks(1);
    assert_eq!(arena.state.players[&ATTACKER].main_hand_stack().damage(), 1);
}

/// The mace's smash after a fall of `fall` with `weapon`.
fn smash(weapon: ItemStack, fall: f64) -> Arena {
    let mut arena = Arena::new(weapon, 2.5);
    arena
        .state
        .players
        .get_mut(&ATTACKER)
        .unwrap()
        .living_mut()
        .fall_distance = fall;
    let victim = arena.id(VICTIM);
    arena.attack(victim);
    arena
}

#[test]
fn mace_smash_in_the_game_loop_s11() {
    let arena = smash(stack("minecraft:mace", &[]), 3.0);
    let (attacker_id, observer_id) = (arena.id(ATTACKER), arena.id(OBSERVER));
    // Standing on the floor: no critical, (6 + 12).
    assert_eq!(arena.health(VICTIM), 2.0);
    let attacker = arena.take(ATTACKER);
    // The attacker's own motion: y 0.01 at once.
    let motions = Arena::motions(&attacker, attacker_id);
    assert_eq!(motions.len(), 1);
    assert!((motions[0].y - 0.01).abs() < 1e-4, "{motions:?}");
    assert!(sound_names(&attacker).contains(&"item.mace.smash_ground".to_owned()));
    let events = decoded::<LevelEvent>(&attacker);
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].event, events[0].pos, events[0].data),
        (2013, BlockPos::new(2, -61, 0), 750)
    );
    // The Observer (2 blocks from the victim) gets its push at once: (0, +0.7, 1.05).
    let observer = arena.take(OBSERVER);
    let push = Arena::motions(&observer, observer_id);
    assert_eq!(push.len(), 1);
    assert!((push[0].z - 1.05).abs() < 1e-3, "{push:?}");
    assert!(push[0].y > 0.6, "{push:?}");
    // The fall resets (no fall damage on landing) and the impulse context is set.
    let living = arena.state.players[&ATTACKER].living();
    assert_eq!(living.fall_distance, 0.0);
    assert!(living.impulse.impact.is_some());
    assert_eq!(living.impulse.grace, 40);
}

/// The index of the first packet `P` in `messages`.
fn first<P: plank_protocol::Packet + Decode>(messages: &[Outbound]) -> usize {
    messages
        .iter()
        .position(|m| !decoded::<P>(std::slice::from_ref(m)).is_empty())
        .expect("the packet was sent")
}

/// `Player.itemAttackInteraction`: `doPostAttackEffectsWithItemSource` runs Wind Burst's
/// explosion inside the attack, after the smash (`hurtEnemy`) and before `postHurtEnemy` and
/// `damageStatsAndHearts`; the pushed motions go out at the next tracker pass, which comes
/// before the players' server travel.
#[test]
fn wind_burst_explodes_inside_the_attack() {
    let weapon = stack("minecraft:mace", &[("minecraft:wind_burst", 1)]);
    let mut arena = Arena::new(weapon, 2.5);
    arena
        .state
        .players
        .get_mut(&ATTACKER)
        .unwrap()
        .living_mut()
        .fall_distance = 3.0;
    let ids = [ATTACKER, VICTIM, OBSERVER].map(|c| arena.id(c));
    let before = [ATTACKER, VICTIM, OBSERVER].map(|c| arena.state.players[&c].vitals().body.motion);
    arena.attack(ids[1]);

    // At packet time: one `explode` for everyone, with its own push.
    let sent = [ATTACKER, VICTIM, OBSERVER].map(|c| arena.take(c));
    let pushes = [0, 1, 2].map(|i| {
        let explosions = decoded::<Explode>(&sent[i]);
        assert_eq!(explosions.len(), 1);
        assert_eq!(explosions[0].radius, 3.5);
        explosions[0].player_knockback.unwrap()
    });
    let near = |a: Vec3, b: Vec3| {
        assert!(a.distance_squared(b) < 1e-5, "{a:?} != {b:?}");
    };
    near(pushes[0], Vec3::new(0.0, 1.2, 0.0));
    near(pushes[1], Vec3::new(0.666, 0.5395, 0.0));
    assert!(pushes[2].z > 0.3, "{pushes:?}");
    // The smash's level event, then the burst, then the damage indicator.
    let burst = first::<Explode>(&sent[0]);
    assert!(first::<LevelEvent>(&sent[0]) < burst);
    assert!(burst < first::<play::LevelParticles>(&sent[0]));
    // `onExplosionHit` of a burst without a source entity keeps the smash's impact and
    // spends the grace; `postHurtEnemy` follows with the fall reset.
    let living = arena.state.players[&ATTACKER].living();
    assert_eq!(living.impulse.grace, 0);
    assert!(living.impulse.impact.is_some());
    assert_eq!(living.fall_distance, 0.0);

    // The next tick sends the motions as the burst left them, and no second burst.
    arena.ticks(1);
    let attacker = arena.take(ATTACKER);
    assert!(decoded::<Explode>(&attacker).is_empty());
    let observer = arena.take(OBSERVER);
    let add = |a: Vec3, b: Vec3| Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z);
    // The attacker: the smash sets its y to 0.01, the burst adds 1.2.
    near(
        *Arena::motions(&observer, ids[0]).last().unwrap(),
        add(
            Vec3::new(before[0].x, f64::from(0.01_f32), before[0].z),
            pushes[0],
        ),
    );
    near(
        *Arena::motions(&observer, ids[1]).last().unwrap(),
        add(before[1], pushes[1]),
    );
    // The motion the official server sends for the victim of this smash.
    near(
        *Arena::motions(&observer, ids[1]).last().unwrap(),
        Vec3::new(0.666, 0.461, 0.0),
    );
    // The bystander: the smash's area push (0, 0.7, 1.05), then the burst.
    near(
        *Arena::motions(&attacker, ids[2]).last().unwrap(),
        add(
            add(before[2], Vec3::new(0.0, f64::from(0.7_f32), 1.05)),
            pushes[2],
        ),
    );
    assert_eq!(arena.health(VICTIM), 2.0);

    // The bystander's server travel steps as it comes down, about half a second later: the
    // Victim hears both steps, where the official server plays them (eighths of a block).
    arena.ticks(30);
    let heard: Vec<(i32, i32)> = decoded::<Sound>(&arena.take(VICTIM))
        .iter()
        .map(|sound| (sound.x, sound.z))
        .collect();
    for step in [(20, 22), (20, 21)] {
        assert!(heard.contains(&step), "{step:?} in {heard:?}");
    }
}

#[test]
fn redirectable_attack_deflects_aim() {
    let mut arena = Arena::new(ItemStack::EMPTY, 8.5);
    arena.state.handle(
        Inbound::Console {
            line: "summon minecraft:fireball 2.5 -59 0.5 {acceleration_power:0.0d,Motion:[0.0d,0.0d,0.0d]}"
                .to_owned(),
        },
        Instant::now(),
    );
    pump(&mut arena.state, &arena.storage, &arena.channel);
    let id = arena
        .state
        .block_changes
        .context
        .entities
        .iter()
        .find(|e| matches!(&e.kind, EntityKind::Projectile(_)))
        .map(|e| e.base.id)
        .unwrap();
    arena.take_all();
    arena
        .state
        .tracking
        .strength_event(ATTACKER, StrengthEvent::Punch);
    arena.ticks(20);
    arena.take_all();
    arena.attack(id);
    let entity = arena.state.block_changes.context.entities.get(id).unwrap();
    // AIM_DEFLECT along the attacker's look (+x), the attacker the owner.
    assert!(
        (entity.base.motion.x - 1.0).abs() < 1e-6,
        "{:?}",
        entity.base.motion
    );
    let EntityKind::Projectile(projectile) = &entity.kind else {
        panic!("not a projectile");
    };
    assert_eq!(
        projectile.common.owner,
        Some(arena.state.players[&ATTACKER].uuid().as_u128())
    );
    // `attack.nodamage` to the others only; the attack counter reset.
    assert!(sound_names(&arena.take(ATTACKER)).is_empty());
    assert_eq!(
        sound_names(&arena.take(OBSERVER)),
        ["entity.player.attack.nodamage"]
    );
    assert_eq!(arena.state.tracking.attack_strength(ATTACKER).ticker, 0);
}

/// A jab on a mob hurts it with the spear's damage (the mob path of `stabAttack`; before this
/// the jab reached only players and projectiles). A villager: its box rises above the
/// attacker's eyes, a cow's does not.
#[test]
fn stab_hurts_a_mob() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 9.5);
    let villager = arena
        .state
        .summon_entity("minecraft:villager", Vec3::new(3.0, -60.0, 0.5), None)
        .unwrap();
    arena.ticks(2);
    arena.take_all();
    let before = arena.state.mob_health(villager).unwrap();
    arena.stab();
    let after = arena.state.mob_health(villager).unwrap();
    assert_eq!(before - after, 3.0, "iron spear damage");
    let sounds = sound_names(&arena.take(ATTACKER));
    assert!(sounds.contains(&"item.spear.hit".to_owned()), "{sounds:?}");
}

/// The shared damage-source list going stale: player 1 ticks first, player 2's kinetic
/// charge then kills it (dropping its custom-named main hand, which changes its source), and
/// player 3's context is built afterwards. The old per-call rebuild sees player 1's new
/// source; a list kept across the tick sees the one from before player 1's death.
#[test]
fn a_kinetic_charge_that_kills_an_already_ticked_player() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 2.5);
    // Player 1 (first in the tick order): one hit from dying, a custom-named main hand.
    {
        let mut named = stack("minecraft:diamond_sword", &[]);
        named.set(
            plank_items::ComponentType::CUSTOM_NAME,
            ComponentValue::Text(Arc::new(plank_items::components::text::Text::literal(
                "Doom",
            ))),
        );
        let player = arena.state.players.get_mut(&ATTACKER).unwrap();
        player.inventory_mut().items.set_stack(0, named);
        player.living_mut().health = 1.0;
        player.living_mut().invulnerable_time = 0;
    }
    // Player 2 (second): a kinetic spear charge due this tick, aimed at player 1.
    {
        let player = arena.state.players.get_mut(&VICTIM).unwrap();
        player
            .inventory_mut()
            .items
            .set_stack(0, stack("minecraft:iron_spear", &[]));
        player.living_mut().use_state.start(
            plank_game::interaction::place_context::Hand::Main,
            stack("minecraft:iron_spear", &[]),
            72_000,
        );
        player.living_mut().weapons.kinetic_due = Some(20);
        player.vitals_mut().known_movement = Vec3::new(-0.5, 0.0, 0.0);
    }
    arena.ticks(1);
    // The charge killed player 1: its main hand dropped.
    assert!(
        arena.state.players[&ATTACKER].main_hand_stack().is_empty(),
        "victim health {} dead {} changed-player using {} due {:?}",
        arena.health(ATTACKER),
        arena.state.players[&ATTACKER].living().dead,
        arena.state.players[&VICTIM].living().use_state.is_using(),
        arena.state.players[&VICTIM].living().weapons.kinetic_due,
    );
}

/// `KineticWeapon.getMotion`: a target that rides and is no player has the speed of its root
/// vehicle, so a charge after a jockey fleeing as fast does no damage.
#[test]
fn a_kinetic_charge_reads_a_mob_riders_root_vehicle_speed() {
    for fleeing in [false, true] {
        let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 30.5);
        arena.state.handle(
            Inbound::Console {
                line: "summon minecraft:pig 3.5 -60 0.5 {NoAI:1b,Passengers:[{id:\"minecraft:zombie\",NoAI:1b}]}"
                    .to_owned(),
            },
            Instant::now(),
        );
        arena.ticks(2);
        let store = &mut arena.state.block_changes.context.entities;
        let zombie = store
            .iter()
            .find(|e| e.base.vehicle.is_some())
            .map(|e| e.base.id)
            .unwrap();
        let pig = store.get(zombie).unwrap().base.vehicle.unwrap();
        let base = &mut store.get_mut(pig).unwrap().base;
        base.compute_speed();
        if fleeing {
            base.pos.x += 0.5;
        }
        base.compute_speed();
        let player = arena.state.players.get_mut(&ATTACKER).unwrap();
        player.vitals_mut().known_movement = Vec3::new(0.5, 0.0, 0.0);
        let living = player.living_mut();
        living.use_state.start(
            plank_game::interaction::place_context::Hand::Main,
            stack("minecraft:iron_spear", &[]),
            72_000,
        );
        living.weapons.kinetic_due = Some(20);
        let before = arena.state.mob_health(zombie).unwrap();
        arena.state.kinetic_charge(ATTACKER);
        let hurt = arena.state.mob_health(zombie).unwrap() < before;
        assert_eq!(hurt, !fleeing);
    }
}

/// `isPassengerOfSameVehicle` compares root vehicles: two players at different levels of one
/// stack do not push each other.
#[test]
fn players_of_one_vehicle_stack_do_not_push_each_other() {
    let mut arena = Arena::new(ItemStack::EMPTY, 2.5);
    let boat = arena
        .state
        .summon_entity("minecraft:oak_boat", Vec3::new(1.0, -60.0, 0.5), None)
        .unwrap();
    let pig = arena
        .state
        .summon_entity("minecraft:pig", Vec3::new(1.0, -60.0, 0.5), None)
        .unwrap();
    let (attacker, victim) = (arena.id(ATTACKER), arena.id(VICTIM));
    let (mut world, mut players) = arena.state.entity_phase_parts();
    assert!(plank_game::entity::mount::mount(&mut world, pig, boat));
    assert!(plank_game::entity::mount::mount_player(
        &mut world,
        &mut players,
        attacker,
        boat
    ));
    assert!(plank_game::entity::mount::mount_player(
        &mut world,
        &mut players,
        victim,
        pig
    ));
    for (connection, x) in [(ATTACKER, 1.0), (VICTIM, 1.3)] {
        let player = arena.state.players.get_mut(&connection).unwrap();
        player.set_rider_pos(Vec3::new(x, -59.0, 0.5));
    }
    arena.state.players_server_travel();
    for connection in [ATTACKER, VICTIM] {
        let motion = arena.state.players[&connection].vitals().body.motion;
        assert_eq!((motion.x, motion.z), (0.0, 0.0), "{connection}");
    }
}

/// A charge fast enough for the dismount condition takes the target off its mount, a player
/// as well as a mob.
#[test]
fn a_kinetic_charge_dismounts_its_target() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 3.5);
    let pig = arena
        .state
        .summon_entity("minecraft:pig", Vec3::new(3.5, -60.0, 0.5), None)
        .unwrap();
    let victim = arena.id(VICTIM);
    let (mut world, mut players) = arena.state.entity_phase_parts();
    assert!(plank_game::entity::mount::mount_player(
        &mut world,
        &mut players,
        victim,
        pig
    ));
    let player = arena.state.players.get_mut(&ATTACKER).unwrap();
    player.vitals_mut().known_movement = Vec3::new(0.8, 0.0, 0.0);
    let living = player.living_mut();
    living.use_state.start(
        plank_game::interaction::place_context::Hand::Main,
        stack("minecraft:iron_spear", &[]),
        72_000,
    );
    living.weapons.kinetic_due = Some(13);
    arena.state.kinetic_charge(ATTACKER);
    assert_eq!(arena.state.players[&VICTIM].vehicle(), None);
}

/// `PiercingWeapon.canHitEntity` takes any live interaction: the stab records the attack,
/// and one with a response also takes the knockback.
#[test]
fn a_stab_registers_on_an_interaction() {
    use plank_game::entity::EntityKind;

    for response in [false, true] {
        let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 8.5);
        arena.state.handle(
            Inbound::Console {
                line: format!(
                    "summon minecraft:interaction 3.5 -60 0.5 {{width:1.0f,height:2.0f,response:{}}}",
                    u8::from(response)
                ),
            },
            Instant::now(),
        );
        arena.stab();
        let (interaction, motion) = arena
            .state
            .block_changes
            .context
            .entities
            .iter()
            .find_map(|entity| match &entity.kind {
                EntityKind::Interaction(interaction) => {
                    Some((interaction.clone(), entity.base.motion))
                }
                _ => None,
            })
            .expect("the interaction");
        let attack = interaction.attack.expect("the stab is recorded");
        assert_eq!(attack.player, GameProfile::offline("Attacker").id.as_u128());
        assert_eq!(motion.x > 0.0, response, "{motion:?}");
    }
}

/// Summons `kind` two blocks in front of the Attacker, who then has fallen 3 blocks.
fn falling_on_record(arena: &mut Arena, kind: &str, nbt: Option<&plank_nbt::Compound>) -> i32 {
    let id = arena
        .state
        .summon_entity(kind, Vec3::new(2.5, -60.0, 0.5), nbt)
        .unwrap();
    arena.ticks(2);
    arena.take_all();
    arena
        .state
        .players
        .get_mut(&ATTACKER)
        .unwrap()
        .living_mut()
        .fall_distance = 3.0;
    id
}

/// The wind bursts (radius 3.5; a crystal's own explosion is larger) among `messages`.
fn bursts(messages: &[Outbound]) -> usize {
    decoded::<Explode>(messages)
        .iter()
        .filter(|explosion| explosion.radius == 3.5)
        .count()
}

/// `Player.attack`: a hurt that returns true runs `itemAttackInteraction` for any entity: the
/// post-attack effects (Wind Burst), and for a living one (an armor stand) the mace's smash
/// before them and the wear and fall reset after them.
#[test]
fn a_mace_hit_on_a_record_that_took_it_bursts() {
    for (kind, living) in [
        ("minecraft:oak_boat", false),
        ("minecraft:minecart", false),
        ("minecraft:end_crystal", false),
        ("minecraft:armor_stand", true),
    ] {
        let weapon = stack("minecraft:mace", &[("minecraft:wind_burst", 1)]);
        let mut arena = Arena::new(weapon, 12.5);
        // The crystal's own explosion must leave the Attacker alive.
        arena.state.handle(
            Inbound::Console {
                line: "effect give Attacker minecraft:resistance 100 4".to_owned(),
            },
            Instant::now(),
        );
        let id = falling_on_record(&mut arena, kind, None);
        arena.attack(id);
        let sent = arena.take(ATTACKER);
        assert_eq!(bursts(&sent), 1, "{kind}");
        let smashed = decoded::<LevelEvent>(&sent)
            .iter()
            .any(|event| event.event == 2013);
        assert_eq!(smashed, living, "{kind}");
        let player = &arena.state.players[&ATTACKER];
        assert_eq!(
            player.main_hand_stack().damage(),
            i32::from(living),
            "{kind}"
        );
        if living {
            assert_eq!(player.living().fall_distance, 0.0, "{kind}");
        }
        assert!(player.living().food.exhaustion > 0.0, "{kind}");
    }
}

/// A hurt that returns false gives nothing but the `nodamage` sound.
#[test]
fn a_mace_hit_on_a_record_that_refused_it_does_nothing() {
    for (kind, flag) in [
        ("minecraft:oak_boat", "Invulnerable"),
        ("minecraft:end_crystal", "Invulnerable"),
        ("minecraft:armor_stand", "Invisible"),
    ] {
        let weapon = stack("minecraft:mace", &[("minecraft:wind_burst", 1)]);
        let mut arena = Arena::new(weapon, 12.5);
        let nbt = plank_nbt::Compound::new().with(flag, true);
        let id = falling_on_record(&mut arena, kind, Some(&nbt));
        arena.attack(id);
        let sent = arena.take(ATTACKER);
        assert!(decoded::<Explode>(&sent).is_empty(), "{kind}");
        assert!(decoded::<LevelEvent>(&sent).is_empty(), "{kind}");
        assert_eq!(
            sound_names(&sent),
            ["entity.player.attack.nodamage"],
            "{kind}"
        );
        let player = &arena.state.players[&ATTACKER];
        assert_eq!(player.main_hand_stack().damage(), 0, "{kind}");
        assert_eq!(player.living().food.exhaustion, 0.0, "{kind}");
    }
}

/// Fire Aspect burns what took the hit, a boat too.
#[test]
fn fire_aspect_burns_a_boat_hit() {
    let weapon = stack("minecraft:stick", &[("minecraft:fire_aspect", 1)]);
    let mut arena = Arena::new(weapon, 12.5);
    let id = falling_on_record(&mut arena, "minecraft:oak_boat", None);
    arena.attack(id);
    let boat = arena.state.block_changes.context.entities.get(id).unwrap();
    assert!(boat.base.remaining_fire_ticks > 0);
}

/// `stabAttack` on what takes a hurt: the hurt, then the post-attack effects, and the wear for
/// a living target. The stab is applied directly.
#[test]
fn a_stab_hurts_a_record_and_runs_what_follows() {
    for (kind, living) in [
        ("minecraft:oak_boat", false),
        ("minecraft:armor_stand", true),
    ] {
        let weapon = stack("minecraft:iron_spear", &[("minecraft:fire_aspect", 1)]);
        let mut arena = Arena::new(weapon, 12.5);
        let id = falling_on_record(&mut arena, kind, None);
        let attacker = EntityRef::Player(arena.id(ATTACKER));
        let mut source = plank_game::living::damage::DamageSource::of("minecraft:spear");
        source.direct = Some(attacker);
        source.causing = Some(attacker);
        let hit = StabHit {
            target: EntityRef::Stored(id),
            target_box: [2.0, -60.0, 0.0, 3.0, -59.0, 1.0],
            source,
            damage: Some(1.0),
            knockback: Some(0.0),
            dismount: false,
            direction: (-1.0, 0.0),
            magic: false,
            slot: EquipmentSlot::Mainhand,
            weapon_damage: Some(1),
        };
        assert!(arena.state.apply_stab_hit(ATTACKER, &hit), "{kind}");
        let record = arena.state.block_changes.context.entities.get(id).unwrap();
        assert!(record.base.remaining_fire_ticks > 0, "{kind}");
        let worn = arena.state.players[&ATTACKER].main_hand_stack().damage();
        assert_eq!(worn, i32::from(living), "{kind}");
    }
}

/// A stab on an armor stand inside the spawn protection does nothing for who is no operator.
#[test]
fn a_stab_does_not_reach_a_protected_armor_stand() {
    let weapon = stack("minecraft:iron_spear", &[("minecraft:fire_aspect", 1)]);
    let mut arena = Arena::new(weapon, 12.5);
    let id = falling_on_record(&mut arena, "minecraft:armor_stand", None);
    let attacker = EntityRef::Player(arena.id(ATTACKER));
    let mut source = plank_game::living::damage::DamageSource::of("minecraft:spear");
    source.direct = Some(attacker);
    source.causing = Some(attacker);
    let hit = StabHit {
        target: EntityRef::Stored(id),
        target_box: [2.0, -60.0, 0.0, 3.0, -59.0, 1.0],
        source,
        damage: Some(1.0),
        knockback: Some(0.0),
        dismount: false,
        direction: (-1.0, 0.0),
        magic: false,
        slot: EquipmentSlot::Mainhand,
        weapon_damage: Some(1),
    };
    Arc::make_mut(&mut arena.state.settings).spawn_protection = 1000;
    arena.state.handle(
        Inbound::Console {
            line: "op Somebody".to_owned(),
        },
        Instant::now(),
    );
    assert!(!arena.state.apply_stab_hit(ATTACKER, &hit));
    let record = arena.state.block_changes.context.entities.get(id).unwrap();
    assert_eq!(record.base.remaining_fire_ticks, 0);
    Arc::make_mut(&mut arena.state.settings).spawn_protection = 0;
    assert!(arena.state.apply_stab_hit(ATTACKER, &hit));
}

/// `skipAttackInteraction` of a block-attached entity: the stab hurts it and ends there, with
/// no push and no exhaustion; a leash knot is hit by a melee attack the same way.
#[test]
fn a_stab_or_a_hit_on_a_block_attached_entity_only_hurts_it() {
    let block =
        plank_nbt::Compound::new().with("block_pos", plank_nbt::Tag::IntArray(vec![2, -60, 0]));
    for kind in [
        "minecraft:item_frame",
        "minecraft:painting",
        "minecraft:leash_knot",
    ] {
        let weapon = stack("minecraft:iron_spear", &[]);
        let mut arena = Arena::new(weapon, 12.5);
        let id = falling_on_record(&mut arena, kind, Some(&block));
        let attacker = EntityRef::Player(arena.id(ATTACKER));
        let mut source = plank_game::living::damage::DamageSource::of("minecraft:spear");
        source.direct = Some(attacker);
        source.causing = Some(attacker);
        let hit = StabHit {
            target: EntityRef::Stored(id),
            target_box: [2.0, -60.0, 0.0, 3.0, -59.0, 1.0],
            source,
            damage: Some(1.0),
            knockback: Some(1.0),
            dismount: false,
            direction: (-1.0, 0.0),
            magic: false,
            slot: EquipmentSlot::Mainhand,
            weapon_damage: Some(1),
        };
        let before = arena.state.players[&ATTACKER].living().food.exhaustion;
        assert!(!arena.state.apply_stab_hit(ATTACKER, &hit), "{kind}");
        let entities = &arena.state.block_changes.context.entities;
        assert!(entities.get(id).is_none(), "{kind}");
        let after = arena.state.players[&ATTACKER].living().food.exhaustion;
        assert!((after - before).abs() < f32::EPSILON, "{kind}");
    }
    let mut arena = Arena::new(stack("minecraft:iron_sword", &[]), 12.5);
    let knot = falling_on_record(&mut arena, "minecraft:leash_knot", Some(&block));
    arena.attack(knot);
    assert!(
        arena
            .state
            .block_changes
            .context
            .entities
            .get(knot)
            .is_none()
    );
}

/// A hovering dragon facing +x with its parts placed, its head at the attacker's side.
fn dragon_in_front(arena: &mut Arena, at: Vec3) -> i32 {
    let mut nbt = plank_nbt::Compound::new();
    nbt.insert(
        "Rotation",
        plank_nbt::Tag::List(vec![
            plank_nbt::Tag::Float(-90.0),
            plank_nbt::Tag::Float(0.0),
        ]),
    );
    let dragon = arena
        .state
        .summon_entity("minecraft:ender_dragon", at, Some(&nbt))
        .unwrap();
    arena.ticks(3);
    // The parts' contact with the attacker is none of these tests' business.
    let player = arena.state.players.get_mut(&ATTACKER).unwrap();
    player.living_mut().health = 20.0;
    player.living_mut().invulnerable_time = 0;
    player.living_mut().damage_cooldown = 0;
    arena.take_all();
    dragon
}

/// The head (at x 3.5) and the neck (round x 4.5) lie on the stab's ray.
const DRAGON_ON_THE_RAY: Vec3 = Vec3::new(10.0, -58.0, 0.5);

fn weapon_damage(arena: &Arena) -> i32 {
    arena.state.players[&ATTACKER].main_hand_stack().damage()
}

/// A jab reaches the dragon through every part on its ray (`PiercingWeapon.attack`), each
/// with the part's rule and inside one hurt cooldown: the head's whole damage counts.
#[test]
fn a_jab_hurts_the_dragon_through_its_parts() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 30.5);
    let dragon = dragon_in_front(&mut arena, DRAGON_ON_THE_RAY);
    let before = arena.state.mob_health(dragon).unwrap();
    arena.stab();
    assert_eq!(before - arena.state.mob_health(dragon).unwrap(), 3.0);
    // Each part hit is a `stabAttack` of its own and wears the spear.
    assert_eq!(weapon_damage(&arena), 2);
}

/// A charge takes the dragon itself, once, by the body's rule (`KineticWeapon`,
/// `EnderDragon.hurtServer`), however many parts it touches, and remembers the dragon.
#[test]
fn a_charge_hurts_the_dragon_once_by_the_body_rule() {
    let mut arena = Arena::new(stack("minecraft:iron_spear", &[]), 30.5);
    let dragon = dragon_in_front(&mut arena, DRAGON_ON_THE_RAY);
    let before = arena.state.mob_health(dragon).unwrap();
    let player = arena.state.players.get_mut(&ATTACKER).unwrap();
    player.vitals_mut().known_movement = Vec3::new(0.8, 0.0, 0.0);
    let living = player.living_mut();
    living.use_state.start(
        plank_game::interaction::place_context::Hand::Main,
        stack("minecraft:iron_spear", &[]),
        72_000,
    );
    living.weapons.kinetic_due = Some(13);
    arena.state.kinetic_charge(ATTACKER);
    // 1 + floor(16 x 0.95) = 16, the body taking a quarter and one.
    assert_eq!(before - arena.state.mob_health(dragon).unwrap(), 5.0);
    assert_eq!(weapon_damage(&arena), 1);
}

/// A melee hit on a part hurts the dragon by the part's rule.
#[test]
fn an_attack_on_a_dragon_part_hurts_the_dragon() {
    let mut arena = Arena::new(stack("minecraft:iron_sword", &[]), 30.5);
    let dragon = dragon_in_front(&mut arena, Vec3::new(9.0, -58.0, 0.5));
    let head = arena.state.block_changes.context.entities.part_ids(dragon)[0];
    let before = arena.state.mob_health(dragon).unwrap();
    arena.attack(head);
    assert_eq!(before - arena.state.mob_health(dragon).unwrap(), 6.0);
}

/// A mace smash on the dragon's head, seen by the dragon in front of the attacker after a
/// fall of three blocks; returns the arena, the dragon and what the attacker was sent.
fn smash_on_the_head(weapon: ItemStack) -> (Arena, i32, Vec<Outbound>) {
    let mut arena = Arena::new(weapon, 30.5);
    let dragon = dragon_in_front(&mut arena, Vec3::new(9.0, -58.0, 0.5));
    let head = arena.state.block_changes.context.entities.part_ids(dragon)[0];
    let player = arena.state.players.get_mut(&ATTACKER).unwrap();
    player.living_mut().fall_distance = 3.0;
    arena.attack(head);
    let sent = arena.take(ATTACKER);
    (arena, dragon, sent)
}

/// `Player.itemAttackInteraction` runs the weapon's effects with the part as the victim:
/// Wind Burst, the attacker's own, bursts, and Fire Aspect burns the part, not the dragon.
#[test]
fn wind_burst_bursts_on_a_dragon_part() {
    let weapon = stack(
        "minecraft:mace",
        &[("minecraft:wind_burst", 1), ("minecraft:fire_aspect", 1)],
    );
    let (arena, dragon, sent) = smash_on_the_head(weapon);
    assert_eq!(decoded::<Explode>(&sent).len(), 1);
    let entities = &arena.state.block_changes.context.entities;
    assert_eq!(entities.get(dragon).unwrap().base.remaining_fire_ticks, 0);
}

/// `MaceItem.hurtEnemy` gets the dragon, not the part: the event and the 3.5 blocks are
/// measured from the dragon, and its own smash does not push it.
#[test]
fn a_smash_on_a_dragon_part_is_the_dragons() {
    let (mut arena, dragon, sent) = smash_on_the_head(stack("minecraft:mace", &[]));
    let events = decoded::<LevelEvent>(&sent);
    let smashes: Vec<_> = events.iter().filter(|e| e.event == 2013).collect();
    assert_eq!(smashes.len(), 1);
    assert_eq!(smashes[0].pos, BlockPos::new(9, -59, 0));
    let entities = &arena.state.block_changes.context.entities;
    assert_eq!(entities.get(dragon).unwrap().base.motion, Vec3::ZERO);
    // The Observer is beside the head and far from the dragon.
    let observer = arena.id(OBSERVER);
    let pushed = arena.take(OBSERVER);
    assert!(Arena::motions(&pushed, observer).is_empty());
    arena.ticks(1);
}
