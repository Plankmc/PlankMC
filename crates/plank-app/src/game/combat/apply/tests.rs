//! Applying melee attacks in the game loop (M10 design D37; S16, S18): S16's arena with an
//! Attacker (connection 1) at (0.5, -60, 0.5) facing +x, a Victim (2) at (2.5, -60, 0.5) and
//! an Observer (3) at (0.5, -60, 6.5); the resolver's effects go through `apply_attack`.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use plank_game::attribute::definitions::names;
use plank_game::combat::attack::{self, AttackerSnapshot, TargetSnapshot};
use plank_game::util::java_random::JavaRandom;
use plank_items::components::records::Enchantments;
use plank_items::registry::{Enchantments as EnchantmentRegistry, Ref};
use plank_items::{ComponentValue, ItemId, ItemStack};
use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::{
    self, DamageEvent, HurtAnimation, PlayerCombatEnter, UpdateAttributes,
};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile};

use super::super::super::Inbound;
use super::super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
use super::super::super::world_state::game_rules::RuleValue;
use super::*;

const ATTACKER: ConnectionId = 1;
const VICTIM: ConnectionId = 2;
const OBSERVER: ConnectionId = 3;
const SWEEPER: ConnectionId = 4;
const OUTSIDER: ConnectionId = 5;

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

fn send(state: &mut ServerState, connection: ConnectionId, packet: play::Serverbound) {
    state.handle(Inbound::Packet { connection, packet }, Instant::now());
}

fn join_as(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline(name),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    send(
        state,
        connection,
        play::Serverbound::PlayerLoaded(play::PlayerLoaded),
    );
    state.tick(Instant::now());
    pump(state, storage, channel);
    recorder
}

fn console(state: &mut ServerState, line: &str) {
    state.handle(
        Inbound::Console {
            line: line.to_owned(),
        },
        Instant::now(),
    );
}

fn stack(item: &str) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(&format!("minecraft:{item}")).unwrap(), 1)
}

fn enchanted(item: &str, enchantments: &[(&str, i32)]) -> ItemStack {
    let mut stack = stack(item);
    let levels: BTreeMap<Ref<EnchantmentRegistry>, i32> = enchantments
        .iter()
        .map(|(name, level)| (Ref::from_name(name).unwrap(), *level))
        .collect();
    stack.set(
        plank_items::ComponentType::ENCHANTMENTS,
        ComponentValue::Enchantments(Arc::new(Enchantments { levels })),
    );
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

/// The packet ids and bodies in the messages.
fn bodies(messages: &[Outbound]) -> Vec<(i32, Vec<u8>)> {
    messages
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?;
                Some((id.0, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

fn ids(messages: &[Outbound]) -> Vec<i32> {
    bodies(messages).into_iter().map(|(id, _)| id).collect()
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

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/fixtures/26.3/m10/x3/{name}.bin",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

struct Arena {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    clients: BTreeMap<ConnectionId, Recorder>,
}

impl Arena {
    /// S16's three players, `extra` more (Sweeper, Outsider) when asked; the Attacker holds
    /// `weapon`; nobody is invulnerable; recordings cleared.
    fn new(weapon: Option<ItemStack>, sweep_pair: bool) -> Self {
        let (mut state, storage, channel) =
            state_full(2, |_| {}, world_info(), |_| {}, test_ports());
        let mut players = vec![
            (ATTACKER, "Attacker", "0.5 -60 0.5 -90 0"),
            (VICTIM, "Victim", "2.5 -60 0.5 90 0"),
            (OBSERVER, "Observer", "0.5 -60 6.5 180 0"),
        ];
        if sweep_pair {
            players.push((SWEEPER, "Sweeper", "2.5 -60 1.9 90 0"));
            players.push((OUTSIDER, "Outsider", "3.5 -60 -0.9 90 0"));
        }
        let mut clients = BTreeMap::new();
        for (connection, name, _) in &players {
            clients.insert(
                *connection,
                join_as(&mut state, &storage, &channel, *connection, name),
            );
        }
        for (_, name, at) in &players {
            console(&mut state, &format!("tp {name} {at}"));
        }
        if let Some(weapon) = weapon {
            state
                .players
                .get_mut(&ATTACKER)
                .unwrap()
                .inventory_mut()
                .items
                .set_stack(0, weapon);
        }
        let mut arena = Self {
            state,
            storage,
            channel,
            clients,
        };
        arena.ticks(3);
        // A stone floor under the feet (the test world is empty), so the server-side travel
        // (D42) lands the players instead of letting them fall in place; two more ticks rest
        // them on it.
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
        arena.ticks(2);
        arena.reset_victims();
        arena.take_all();
        arena
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.state.tick(Instant::now());
            pump(&mut self.state, &self.storage, &self.channel);
        }
    }

    /// Clears every invulnerability and damage window.
    fn reset_victims(&mut self) {
        for player in self.state.players.values_mut() {
            let living = player.living_mut();
            living.invulnerable_time = 0;
            living.damage_cooldown = 0;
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

    fn player(&self, connection: ConnectionId) -> &crate::game::player::Player {
        &self.state.players[&connection]
    }

    fn body(&mut self, connection: ConnectionId) -> plank_game::living::tick::PlayerBody {
        self.state
            .players
            .get_mut(&connection)
            .unwrap()
            .vitals_mut()
            .body
            .clone()
    }

    fn entity_id(&self, connection: ConnectionId) -> i32 {
        self.player(connection).entity_id()
    }

    fn health(&self, connection: ConnectionId) -> f32 {
        self.player(connection).living().health
    }

    /// The Attacker's snapshot: its attributes, standing, at `strength`.
    fn attacker(&self, strength: f32) -> AttackerSnapshot {
        let player = self.player(ATTACKER);
        let attributes = &player.living().attributes;
        AttackerSnapshot {
            id: player.entity_id(),
            pos: player.pos(),
            yaw: player.yaw(),
            weapon: player.main_hand_stack(),
            attack_damage: attributes.value(names::ATTACK_DAMAGE),
            attack_knockback: attributes.value(names::ATTACK_KNOCKBACK),
            strength,
            fall_distance: 0.0,
            on_ground: true,
            on_climbable: false,
            in_water: false,
            blind: false,
            passenger: false,
            sprinting: self.state.tracking.is_sprinting(ATTACKER),
            known_lateral_speed_sqr: 0.0,
            movement_speed: attributes.value(names::MOVEMENT_SPEED),
            fall_flying: false,
            main_hand: None,
        }
    }

    fn target(&mut self, connection: ConnectionId) -> TargetSnapshot {
        let id = self.entity_id(connection);
        let facts = self.state.player_facts();
        let bounding_box = facts
            .iter()
            .find(|f| f.entity_id == id)
            .unwrap()
            .bounding_box;
        TargetSnapshot {
            target: EntityRef::Player(id),
            bounding_box,
            living: true,
            part: false,
            attackable: true,
            facts: None,
        }
    }

    /// Resolves and applies an attack of the Attacker on `victim` with `attacker`.
    fn hit_with(&mut self, attacker: &AttackerSnapshot, victim: ConnectionId) {
        let target = self.target(victim);
        let effects = attack::attack(attacker, &target, &mut JavaRandom::new(5));
        self.state.apply_attack(ATTACKER, effects);
    }

    fn hit(&mut self, victim: ConnectionId) {
        let attacker = self.attacker(1.0);
        self.hit_with(&attacker, victim);
    }

    fn start_sprinting(&mut self) {
        let id = self.entity_id(ATTACKER);
        send(
            &mut self.state,
            ATTACKER,
            play::Serverbound::PlayerCommand(play::PlayerCommand {
                entity_id: VarInt(id),
                action: VarInt(player_command_action::START_SPRINTING),
                data: VarInt(0),
            }),
        );
    }
}

fn motions(messages: &[Outbound], id: i32) -> Vec<Vec3> {
    decoded::<SetEntityMotion>(messages)
        .into_iter()
        .filter(|m| m.entity_id.0 == id)
        .map(|m| m.velocity.0)
        .collect()
}

fn close(a: Vec3, b: Vec3) -> bool {
    (a.x - b.x).abs() < 1e-4 && (a.y - b.y).abs() < 1e-4 && (a.z - b.z).abs() < 1e-4
}

/// S16: a sprinting hit sends the Victim one direct `set_entity_motion` (0.7, 0.4, 0) at once
/// (the default 0.4 then the extra 0.5 along the yaw), restores its motion and clears the
/// hurt mark, so the next tracker pass sends the Victim nothing more.
#[test]
fn extra_knockback_and_victim_packet() {
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    arena.start_sprinting();
    arena.take_all();
    let before = arena.body(VICTIM).motion;
    arena.hit(VICTIM);
    let victim_id = arena.entity_id(VICTIM);
    let victim = arena.take(VICTIM);
    let direct = motions(&victim, victim_id);
    assert_eq!(direct.len(), 1, "{direct:?}");
    assert!(close(direct[0], Vec3::new(0.7, 0.4, 0.0)), "{direct:?}");
    // S16's golden carries the same motion.
    let golden: SetEntityMotion =
        plank_protocol::decode_exact(&fixture("set_entity_motion.sprint_knockback")).unwrap();
    assert!(close(direct[0], golden.velocity.0), "{golden:?}");
    let body = arena.body(VICTIM);
    assert_eq!(body.motion, before);
    assert!(!body.hurt_marked);
    // Observers never get the knockback itself.
    assert!(motions(&arena.take(OBSERVER), victim_id).is_empty());
    arena.ticks(1);
    assert!(motions(&arena.take(VICTIM), victim_id).is_empty());

    // A plain hit (no extra knockback): the direct packet carries the default knockback.
    arena.reset_victims();
    console(&mut arena.state, "effect give Victim instant_health 1 5");
    arena.ticks(1);
    arena.reset_victims();
    arena.take_all();
    let attacker = arena.attacker(1.0);
    let mut plain = attacker.clone();
    plain.sprinting = false;
    arena.hit_with(&plain, VICTIM);
    let direct = motions(&arena.take(VICTIM), victim_id);
    assert_eq!(direct.len(), 1, "{direct:?}");
    assert!(close(direct[0], Vec3::new(0.4, 0.3608, 0.0)), "{direct:?}");
}

/// D37: an extra knockback slows the attacker × (0.6, 1, 0.6) and ends its sprint (flag and
/// speed modifier).
#[test]
fn attacker_slowdown_sprint_stop() {
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    arena.start_sprinting();
    assert!(arena.state.tracking.is_sprinting(ATTACKER));
    assert!(plank_game::attribute::player::is_sprinting(
        &arena.player(ATTACKER).living().attributes
    ));
    arena
        .state
        .players
        .get_mut(&ATTACKER)
        .unwrap()
        .vitals_mut()
        .body
        .motion = Vec3::new(1.0, -0.5, 2.0);
    arena.hit(VICTIM);
    assert_eq!(arena.body(ATTACKER).motion, Vec3::new(0.6, -0.5, 2.0 * 0.6));
    assert!(!arena.state.tracking.is_sprinting(ATTACKER));
    assert!(!plank_game::attribute::player::is_sprinting(
        &arena.player(ATTACKER).living().attributes
    ));
    // Without an extra knockback the attacker keeps its motion.
    arena.reset_victims();
    arena
        .state
        .players
        .get_mut(&ATTACKER)
        .unwrap()
        .vitals_mut()
        .body
        .motion = Vec3::new(1.0, 0.0, 1.0);
    arena.hit(VICTIM);
    assert_eq!(arena.body(ATTACKER).motion, Vec3::new(1.0, 0.0, 1.0));
}

/// Paper's fan-out: everyone in range hears the attack sound, the attacker last and directly;
/// the victim never hears its own hurt sound; out of range hears nothing.
#[test]
fn sounds_paper_fan_out() {
    let mut arena = Arena::new(None, false);
    arena.hit(VICTIM);
    assert_eq!(arena.health(VICTIM), 19.0);
    let attacker = sound_names(&arena.take(ATTACKER));
    let victim = sound_names(&arena.take(VICTIM));
    let observer = sound_names(&arena.take(OBSERVER));
    assert_eq!(
        attacker,
        ["entity.player.hurt", "entity.player.attack.strong"]
    );
    assert_eq!(observer, attacker);
    assert_eq!(victim, ["entity.player.attack.strong"]);
    // The attacker's own copy is sent directly, after the level's.
    let sound = decoded::<Sound>(&{
        arena.reset_victims();
        arena.hit(VICTIM);
        arena.take(ATTACKER)
    });
    assert_eq!(sound.len(), 2);
    let at = arena.player(ATTACKER).pos();
    assert_eq!(
        (sound[1].x, sound[1].y, sound[1].z),
        (sound_coord(at.x), sound_coord(at.y), sound_coord(at.z))
    );
    // Out of range (beyond 16 blocks): nothing.
    console(&mut arena.state, "tp Observer 0.5 -60 30.5");
    arena.reset_victims();
    arena.take_all();
    arena.hit(VICTIM);
    assert!(sound_names(&arena.take(OBSERVER)).is_empty());
}

/// D37 (S16): ⌊dealt × 0.5⌋ indicators above 2 dealt, at the target's mid-height, spread
/// (0.1, 0, 0.1), speed 0.2 — byte for byte S16's golden; a fist's 1.0 sends none.
#[test]
fn damage_indicator_count() {
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    arena.hit(VICTIM);
    assert_eq!(arena.health(VICTIM), 13.0);
    let indicators: Vec<LevelParticles> = decoded::<LevelParticles>(&arena.take(OBSERVER))
        .into_iter()
        .filter(|p| p.particle == ParticleOptions::DAMAGE_INDICATOR)
        .collect();
    assert_eq!(indicators.len(), 1);
    assert_eq!(indicators[0].count, VarInt(3));
    let mut body = Vec::new();
    indicators[0].encode(&mut body).unwrap();
    assert_eq!(body, fixture("level_particles.damage_indicator"));

    // A fist: 1.0 dealt, no indicator.
    arena
        .state
        .players
        .get_mut(&ATTACKER)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, ItemStack::EMPTY);
    arena.ticks(2);
    arena.reset_victims();
    arena.take_all();
    let health = arena.health(VICTIM);
    arena.hit(VICTIM);
    assert_eq!(arena.health(VICTIM), health - 1.0);
    assert!(decoded::<LevelParticles>(&arena.take(OBSERVER)).is_empty());
}

/// D37: a sword loses `item_damage_per_attack` (1) per hit; at its last point it breaks, the
/// hand empties and entity event 47 reaches the attacker and its viewers.
#[test]
fn weapon_durability_and_break_event() {
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    arena.hit(VICTIM);
    // The attack packet's post-action equipment detection (D36).
    arena.state.detect_equipment_updates(ATTACKER);
    assert_eq!(arena.player(ATTACKER).main_hand_stack().damage(), 1);
    // The weapon re-sync at the next tick (S16): the slot (36) to the attacker and
    // `attack_speed` to self and trackers (the changed stack re-applies its modifiers),
    // nothing at once but the trackers' `set_equipment`.
    let at_once = arena.take(ATTACKER);
    assert!(!ids(&at_once).contains(&<play::ContainerSetSlot as Packet>::ID));
    assert!(!ids(&at_once).contains(&<UpdateAttributes as Packet>::ID));
    arena.take_all();
    arena.ticks(1);
    let own = arena.take(ATTACKER);
    let attacker_id = arena.entity_id(ATTACKER);
    let attack_speed =
        plank_items::registry::id_of("minecraft:attribute", "minecraft:attack_speed")
            .and_then(|id| i32::try_from(id).ok())
            .unwrap();
    for (who, messages) in [("self", &own), ("observer", &arena.take(OBSERVER))] {
        let synced: Vec<i32> = decoded::<UpdateAttributes>(messages)
            .into_iter()
            .filter(|u| u.entity_id.0 == attacker_id)
            .flat_map(|u| u.attributes.into_iter().map(|a| a.attribute.0))
            .collect();
        assert_eq!(synced, [attack_speed], "{who}");
    }
    // Window 0, slot 36 (read by hand: the head of `container_set_slot`).
    let slots: Vec<(i32, i16)> = bodies(&own)
        .into_iter()
        .filter(|(id, _)| *id == <play::ContainerSetSlot as Packet>::ID)
        .map(|(_, body)| {
            let mut rest: &[u8] = &body;
            let window = VarInt::decode(&mut rest).unwrap().0;
            let _state = VarInt::decode(&mut rest).unwrap();
            (window, i16::decode(&mut rest).unwrap())
        })
        .collect();
    assert_eq!(slots, [(0, 36)]);
    let mut worn = stack("diamond_sword");
    let max = worn.max_damage().unwrap();
    worn.set(
        plank_items::ComponentType::DAMAGE,
        ComponentValue::Int(max - 1),
    );
    arena
        .state
        .players
        .get_mut(&ATTACKER)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, worn);
    arena.ticks(1);
    arena.reset_victims();
    arena.take_all();
    arena.hit(VICTIM);
    assert!(arena.player(ATTACKER).main_hand_stack().is_empty());
    let attacker_id = arena.entity_id(ATTACKER);
    for connection in [ATTACKER, OBSERVER] {
        let events: Vec<EntityEvent> = decoded::<EntityEvent>(&arena.take(connection))
            .into_iter()
            .filter(|e| e.entity_id == attacker_id)
            .collect();
        assert_eq!(events.len(), 1, "connection {connection}");
        assert_eq!(events[0].event, 47);
    }
    // A fist costs nothing; an attack refused by the victim costs nothing either.
    arena.reset_victims();
    arena.hit(VICTIM);
    assert!(arena.player(ATTACKER).main_hand_stack().is_empty());
}

/// D34/D37: Fire Aspect II sets the victim on fire for 8 seconds; Thorns (a level that always
/// triggers) hurts the attacker with `thorns` caused by the victim and costs the chestplate 2
/// on top of the hurt's armor wear.
#[test]
fn fire_aspect_and_thorns() {
    let mut arena = Arena::new(
        Some(enchanted("diamond_sword", &[("fire_aspect", 2)])),
        false,
    );
    arena.hit(VICTIM);
    assert_eq!(arena.player(VICTIM).living().fire_ticks, 160);

    let chest = enchanted("diamond_chestplate", &[("thorns", 10)]);
    arena
        .state
        .players
        .get_mut(&VICTIM)
        .unwrap()
        .inventory_mut()
        .items
        .set(38, plank_items::ItemSlot::from_stack(chest));
    arena.ticks(1);
    arena.reset_victims();
    console(&mut arena.state, "effect give Victim instant_health 1 5");
    arena.ticks(1);
    arena.reset_victims();
    arena.take_all();
    arena.hit(VICTIM);
    let attacker = arena.health(ATTACKER);
    assert!((15.0..20.0).contains(&attacker), "{attacker}");
    let thorns = plank_items::registry::id_of("minecraft:damage_type", "minecraft:thorns").unwrap();
    let attacker_id = arena.entity_id(ATTACKER);
    let victim_id = arena.entity_id(VICTIM);
    let events = decoded::<DamageEvent>(&arena.take(ATTACKER));
    assert!(events.iter().any(|e| e.entity_id.0 == attacker_id
        && e.source_type.0 == i32::try_from(thorns).unwrap()
        && e.source_cause_id.0 == Some(victim_id)));
    // The hurt's own armor wear (⌊7 / 4⌋ = 1) and Thorns' 2.
    let chest = arena.player(VICTIM).inventory().items.stack(38).unwrap();
    assert_eq!(chest.damage(), 3);
}

/// Looting reads the causing player's live main hand whatever killed the mob: with a
/// Looting III sword held, a zombie killed by the player's arrow (direct != causing) or
/// by thorns (caused by the player) drops the zombie sequence's flesh with the looting
/// bonus, exactly as a melee kill does (vanilla's `ATTACKING_ENTITY` equipment).
#[test]
fn looting_applies_to_projectile_and_thorns_kills() {
    use plank_game::entity::{EntityKind, EntityRef};
    use plank_game::living::damage::DamageSource;
    use plank_game::loot::random::{RandomSequences, RandomSource, sequence};

    let mut arena = Arena::new(Some(enchanted("diamond_sword", &[("looting", 3)])), false);
    let attacker = arena.entity_id(ATTACKER);
    let zombie_type = plank_game::entity::types::type_id("minecraft:zombie").unwrap();
    let flesh = ItemId::from_name("minecraft:rotten_flesh").unwrap();
    let zombies = |arena: &Arena| -> Vec<i32> {
        arena
            .state
            .block_changes
            .context
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Mob(_) if entity.base.type_id == zombie_type => Some(entity.base.id),
                _ => None,
            })
            .collect()
    };
    let flesh_on_ground = |arena: &Arena| -> i32 {
        arena
            .state
            .block_changes
            .context
            .entities
            .iter()
            .map(|entity| match &entity.kind {
                EntityKind::Item(item) if item.stack().item() == flesh => item.stack().count(),
                _ => 0,
            })
            .sum()
    };

    for (seed, kind) in [
        (0, "minecraft:arrow"),
        (1, "minecraft:thorns"),
        (2, "minecraft:arrow"),
        (3, "minecraft:thorns"),
        (4, "minecraft:arrow"),
        (5, "minecraft:thorns"),
        (6, "minecraft:arrow"),
        (7, "minecraft:thorns"),
        (8, "minecraft:arrow"),
        (9, "minecraft:thorns"),
    ] {
        let before = zombies(&arena);
        console(
            &mut arena.state,
            "summon minecraft:zombie 0.5 -60 5.5 {NoAI:1b,PersistenceRequired:1b}",
        );
        console(
            &mut arena.state,
            "summon minecraft:zombie 2.5 -60 5.5 {NoAI:1b,PersistenceRequired:1b}",
        );
        arena.ticks(1);
        let mut fresh: Vec<i32> = zombies(&arena)
            .into_iter()
            .filter(|id| !before.contains(id))
            .collect();
        fresh.sort_unstable();
        assert_eq!(fresh.len(), 2, "seed {seed}: both zombies summoned");
        arena.state.block_changes.context.loot_sequences = RandomSequences::new(seed);
        let ground_before = flesh_on_ground(&arena);

        let mut source = DamageSource::of(kind);
        source.causing = Some(EntityRef::Player(attacker));
        source.direct = Some(EntityRef::Stored(fresh[0]));
        assert!(
            arena.state.hurt_mob(fresh[1], &source, 1000.0).hurt,
            "seed {seed}: the {kind} kill lands"
        );

        // The zombie table on its sequence: flesh uniform(0, 2) plus the looting
        // bonus round(3 * nextFloat), then the rare pool's chance and pick.
        let mut random = sequence(seed, "minecraft:entities/zombie");
        let mut expected = random.next_int_in_range(0, 2);
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        {
            let grown = (3.0 * random.next_float() + 0.5).floor() as i32;
            expected += grown;
        }
        assert_eq!(
            flesh_on_ground(&arena) - ground_before,
            expected,
            "seed {seed}: looting on a {kind} kill"
        );
        console(&mut arena.state, "kill @e[type=minecraft:item]");
    }
}

/// D34/D37: a mob victim's Thorns armour wears by the same 2 from `change_item_damage` when it
/// strikes back, written back to its equipment.
#[test]
fn thorns_wears_a_mobs_armour() {
    use plank_game::entity::EntityKind;
    use plank_items::components::equippable::EquipmentSlot;

    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    let zombie = arena
        .state
        .summon_entity("minecraft:zombie", Vec3::new(2.5, -60.0, 0.5), None)
        .unwrap();
    let chest = enchanted("diamond_chestplate", &[("thorns", 10)]);
    let entity = arena
        .state
        .block_changes
        .context
        .entities
        .get_mut(zombie)
        .unwrap();
    let EntityKind::Mob(record) = &mut entity.kind else {
        panic!("a zombie is a mob");
    };
    record.mob.equipment.set(EquipmentSlot::Chest, chest);
    let bounding_box = entity.base.bounding_box();
    let target = TargetSnapshot {
        target: EntityRef::Stored(zombie),
        bounding_box,
        living: true,
        part: false,
        attackable: true,
        facts: None,
    };
    let effects = attack::attack(&arena.attacker(1.0), &target, &mut JavaRandom::new(5));
    arena.state.apply_attack(ATTACKER, effects);
    let entity = arena
        .state
        .block_changes
        .context
        .entities
        .get(zombie)
        .unwrap();
    let EntityKind::Mob(record) = &entity.kind else {
        panic!("a zombie is a mob");
    };
    let chest = record.mob.equipment.get(EquipmentSlot::Chest);
    // The hit itself wears nothing off a mob.
    assert_eq!(chest.damage(), 2, "Thorns' 2");
}

/// `Enchantment.doPostAttack`: the chance of a Thorns piece and the Unbreaking of its wear
/// draw from one level random, one after the other: the legs' chance, their two points of
/// wear, then the chest's chance and wear.
#[test]
fn thorns_wear_draws_from_the_random_of_its_chance() {
    use plank_game::entity::EntityKind;
    use plank_game::inventory::durability::hurt_and_break;
    use plank_game::loot::random::{LegacyRandom, RandomSource};
    use plank_items::components::equippable::EquipmentSlot;

    let pieces = [
        (EquipmentSlot::Legs, "diamond_leggings"),
        (EquipmentSlot::Chest, "diamond_chestplate"),
    ];
    for seed in 0..16 {
        let mut arena = Arena::new(None, false);
        let zombie = arena
            .state
            .summon_entity("minecraft:zombie", Vec3::new(2.5, -60.0, 0.5), None)
            .unwrap();
        let armor = |item| enchanted(item, &[("thorns", 3), ("unbreaking", 3)]);
        let entity = arena
            .state
            .block_changes
            .context
            .entities
            .get_mut(zombie)
            .unwrap();
        let EntityKind::Mob(record) = &mut entity.kind else {
            panic!("a zombie is a mob");
        };
        for (slot, item) in pieces {
            record.mob.equipment.set(slot, armor(item));
        }
        let mut expected = LegacyRandom::new(seed);
        let worn = pieces.map(|(_, item)| {
            let mut piece = armor(item);
            if expected.next_float() < 0.45 {
                hurt_and_break(&mut piece, 2, false, &mut expected);
            }
            piece.damage()
        });
        *arena.state.interaction.level_random() = LegacyRandom::new(seed);
        let mut source = DamageSource::of("minecraft:player_attack");
        source.causing = Some(EntityRef::Player(
            arena.state.players[&ATTACKER].entity_id(),
        ));
        source.direct = source.causing;
        arena.state.post_attack(
            ATTACKER,
            EntityRef::Stored(zombie),
            &source,
            &ItemStack::EMPTY,
        );
        let entity = arena.state.block_changes.context.entities.get(zombie);
        let Some(EntityKind::Mob(record)) = entity.map(|e| &e.kind) else {
            panic!("a zombie is a mob");
        };
        let damage = pieces.map(|(slot, _)| record.mob.equipment.get(slot).damage());
        assert_eq!(damage, worn, "seed {seed}");
        assert_eq!(
            *arena.state.interaction.level_random(),
            expected,
            "seed {seed}"
        );
    }
}

/// `onEquippedItemBroken` (`LivingEntity` 3898): a mob's Thorns piece that breaks leaves the
/// slot empty and its slot's break entity event (50 for the chest) goes to the viewers.
#[test]
fn a_broken_thorns_piece_sends_the_break_event() {
    use plank_game::entity::EntityKind;
    use plank_items::ComponentType;
    use plank_items::components::equippable::EquipmentSlot;

    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    let zombie = arena
        .state
        .summon_entity("minecraft:zombie", Vec3::new(2.5, -60.0, 0.5), None)
        .unwrap();
    let chest = enchanted("diamond_chestplate", &[("thorns", 10)]);
    let max = chest.max_damage().unwrap();
    let mut worn = chest;
    worn.set(ComponentType::DAMAGE, ComponentValue::Int(max - 2));
    {
        let entity = arena
            .state
            .block_changes
            .context
            .entities
            .get_mut(zombie)
            .unwrap();
        let EntityKind::Mob(record) = &mut entity.kind else {
            panic!("a zombie is a mob");
        };
        record.mob.equipment.set(EquipmentSlot::Chest, worn);
        record.mob.applied_equipment = record.mob.equipment.clone();
    }
    let bounding_box = arena
        .state
        .block_changes
        .context
        .entities
        .get(zombie)
        .unwrap()
        .base
        .bounding_box();
    arena.take_all();
    let target = TargetSnapshot {
        target: EntityRef::Stored(zombie),
        bounding_box,
        living: true,
        part: false,
        attackable: true,
        facts: None,
    };
    let effects = attack::attack(&arena.attacker(1.0), &target, &mut JavaRandom::new(5));
    arena.state.apply_attack(ATTACKER, effects);
    // The hurt wears 1, Thorns 2: the piece breaks.
    let entity = arena
        .state
        .block_changes
        .context
        .entities
        .get(zombie)
        .unwrap();
    let EntityKind::Mob(record) = &entity.kind else {
        panic!("a zombie is a mob");
    };
    assert!(record.mob.equipment.get(EquipmentSlot::Chest).is_empty());
    let events = decoded::<EntityEvent>(&arena.take(OBSERVER));
    assert!(
        events
            .iter()
            .any(|event| event.entity_id == zombie && event.event == 50),
        "{events:?}"
    );
}

/// Thorns plays its sound a second time, on top of the hurt or the death sound and in the
/// players' category, and the hurt player hears that one too (`playSecondaryHurtSound`).
#[test]
fn thorns_plays_its_second_sound_on_a_player() {
    use plank_protocol::packets::play::{Sound, SoundEventRef};

    let id = |name: &str| plank_items::registry::id_of("minecraft:sound_event", name).unwrap();
    let (thorns, death) = (
        id("minecraft:enchant.thorns.hit"),
        id("minecraft:entity.player.death"),
    );
    let heard = [1, 100].map(|amount| {
        let mut arena = Arena::new(None, false);
        arena.take_all();
        console(
            &mut arena.state,
            &format!("damage Attacker {amount} minecraft:thorns"),
        );
        arena.ticks(1);
        [ATTACKER, VICTIM].map(|who| {
            decoded::<Sound>(&arena.take(who))
                .iter()
                .filter_map(|sound| {
                    let name = match &sound.sound {
                        SoundEventRef::Registry(id) if u32::try_from(*id).ok() == Some(thorns) => {
                            "thorns"
                        }
                        SoundEventRef::Registry(id) if u32::try_from(*id).ok() == Some(death) => {
                            "death"
                        }
                        _ => return None,
                    };
                    assert_eq!(sound.source.0, 7, "the players' category");
                    Some(name)
                })
                .collect::<Vec<_>>()
        })
    });
    assert_eq!(
        heard,
        [
            [vec!["thorns"], vec!["thorns", "thorns"]],
            [vec!["thorns"], vec!["death", "thorns"]]
        ],
        "(the hurt player, the other player) when hurt and when killed"
    );
}

/// Spigot's combat exhaustion: 0.1 per hit; none for a creative attacker.
#[test]
fn exhaustion_point_1() {
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    arena.hit(VICTIM);
    assert_eq!(arena.player(ATTACKER).living().food.exhaustion, 0.1);
    console(&mut arena.state, "gamemode creative Attacker");
    arena.ticks(1);
    arena.reset_victims();
    let before = arena.player(ATTACKER).living().food.exhaustion;
    arena.hit(VICTIM);
    assert_eq!(arena.player(ATTACKER).living().food.exhaustion, before);
}

/// D23/D37: with pvp off the hurt is refused: only `attack.nodamage` (attacker and those in
/// range), no damage, no durability, no exhaustion.
#[test]
fn pvp_off_nodamage() {
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    arena
        .state
        .set_game_rule("pvp", RuleValue::Bool(false))
        .unwrap();
    arena.take_all();
    arena.hit(VICTIM);
    assert_eq!(arena.health(VICTIM), 20.0);
    assert_eq!(arena.player(ATTACKER).main_hand_stack().damage(), 0);
    assert_eq!(arena.player(ATTACKER).living().food.exhaustion, 0.0);
    for connection in [ATTACKER, VICTIM, OBSERVER] {
        let messages = arena.take(connection);
        assert_eq!(
            sound_names(&messages),
            ["entity.player.attack.nodamage"],
            "connection {connection}"
        );
        assert!(decoded::<DamageEvent>(&messages).is_empty());
        assert!(decoded::<LevelParticles>(&messages).is_empty());
    }
}

/// A creative victim refuses the hurt: `attack.nodamage` and nothing else.
#[test]
fn creative_victim_nodamage() {
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    console(&mut arena.state, "gamemode creative Victim");
    arena.ticks(1);
    arena.reset_victims();
    arena.take_all();
    arena.hit(VICTIM);
    assert_eq!(arena.health(VICTIM), 20.0);
    let victim_id = arena.entity_id(VICTIM);
    let attacker = arena.take(ATTACKER);
    assert_eq!(sound_names(&attacker), ["entity.player.attack.nodamage"]);
    assert!(motions(&arena.take(VICTIM), victim_id).is_empty());
    // A refused hit within the invulnerability window plays `nodamage` too (S17).
    console(&mut arena.state, "gamemode survival Victim");
    arena.ticks(1);
    arena.reset_victims();
    arena.hit(VICTIM);
    arena.take_all();
    arena.hit(VICTIM);
    assert_eq!(
        sound_names(&arena.take(ATTACKER)),
        ["entity.player.attack.nodamage"]
    );
}

/// S16's full sword hit with the sweep pair: the Victim's packets in Paper's order
/// (`player_combat_enter`, the `max_health` snapshot, `damage_event`, `hurt_animation`, the
/// direct knockback, the sweep sound, the sweep particle, the indicators), the Attacker's
/// (the Victim's `damage_event` and hurt sound, `attack.sweep`, the Sweeper's hurt, the
/// particle, the indicators), healths 13 / 19 / 20 and the particles byte for byte.
#[test]
fn hit_sequence_matches_s16() {
    let mut arena = Arena::new(Some(stack("diamond_sword")), true);
    assert_eq!(arena.attacker(1.0).attack_damage, 7.0);
    arena.hit(VICTIM);
    assert_eq!(arena.health(VICTIM), 13.0);
    assert_eq!(arena.health(SWEEPER), 19.0);
    assert_eq!(arena.health(OUTSIDER), 20.0);

    let victim = arena.take(VICTIM);
    let victim_ids = ids(&victim);
    let expected_head = [
        <PlayerCombatEnter as Packet>::ID,
        <UpdateAttributes as Packet>::ID,
        <DamageEvent as Packet>::ID,
        <HurtAnimation as Packet>::ID,
        <SetEntityMotion as Packet>::ID,
        <Sound as Packet>::ID,
    ];
    assert_eq!(
        &victim_ids[..expected_head.len()],
        expected_head,
        "{victim_ids:?}"
    );
    // The Victim hears the sweep (not its own hurt sound), then the Sweeper's hurt.
    assert_eq!(
        sound_names(&victim),
        ["entity.player.attack.sweep", "entity.player.hurt"]
    );
    let particles: Vec<(i32, Vec<u8>)> = bodies(&victim)
        .into_iter()
        .filter(|(id, _)| *id == <LevelParticles as Packet>::ID)
        .collect();
    assert_eq!(particles.len(), 2);
    assert_eq!(particles[0].1, fixture("level_particles.sweep_attack"));
    assert_eq!(particles[1].1, fixture("level_particles.damage_indicator"));

    let attacker = arena.take(ATTACKER);
    assert_eq!(
        sound_names(&attacker),
        [
            "entity.player.hurt",
            "entity.player.attack.sweep",
            "entity.player.hurt"
        ]
    );
    let victim_id = arena.entity_id(VICTIM);
    let sweeper_id = arena.entity_id(SWEEPER);
    let damaged: Vec<i32> = decoded::<DamageEvent>(&attacker)
        .into_iter()
        .map(|e| e.entity_id.0)
        .collect();
    assert_eq!(damaged, [victim_id, sweeper_id]);
    // The Sweeper: knocked by the default 0.4 away from the attacker plus 0.4 along the yaw.
    let sweeper = arena.take(SWEEPER);
    let direct = motions(&sweeper, sweeper_id);
    assert!(
        direct.is_empty(),
        "the sweep sends no direct packet: {direct:?}"
    );
    let body = arena.body(SWEEPER);
    assert!(body.hurt_marked);
    assert!(
        close(body.motion, Vec3::new(0.56382, 0.39999, 0.11469)),
        "{:?}",
        body.motion
    );

    // The next tick: the Victim's `set_health 13`; the Victim's restored motion to its viewers
    // only (the knockback's `hasImpulse`); the Sweeper's motion twice to its viewers (the
    // impulse and the hurt mark) and once to itself.
    let restored = arena.body(VICTIM).motion;
    arena.ticks(1);
    let victim = arena.take(VICTIM);
    let healths = decoded::<play::SetHealth>(&victim);
    assert_eq!(healths.last().map(|h| h.health), Some(13.0));
    assert!(motions(&victim, victim_id).is_empty(), "{victim:?}");
    let observer = arena.take(OBSERVER);
    let seen = motions(&observer, victim_id);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(close(seen[0], restored), "{seen:?} vs {restored:?}");
    assert_eq!(motions(&observer, sweeper_id).len(), 2);
    assert_eq!(motions(&arena.take(SWEEPER), sweeper_id).len(), 1);
}

/// A normal armor stand hit by the sweep is pushed like the source's living victim: the
/// knockback changes its motion away from the attacker and marks it for its viewers.
#[test]
fn the_sweep_pushes_a_normal_armor_stand() {
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    let stand = arena
        .state
        .summon_entity("minecraft:armor_stand", Vec3::new(2.5, -60.0, 1.2), None)
        .unwrap();
    let before = arena
        .state
        .block_changes
        .context
        .entities
        .get(stand)
        .unwrap()
        .base
        .motion;
    arena.take_all();
    arena.hit(VICTIM);
    let entity = arena
        .state
        .block_changes
        .context
        .entities
        .get(stand)
        .unwrap();
    assert!(
        (entity.base.motion.x - before.x - 0.4).abs() < 1e-4,
        "{:?} from {before:?}",
        entity.base.motion
    );
    assert!(entity.base.sync_velocity, "the motion goes to its viewers");
}

/// `MaceItem.knockback` over `getEntitiesOfClass(LivingEntity)`: a non-marker armor stand
/// beside the victim is pushed by the smash like any living entity — its own knockback
/// resistance (0 here) scales the push `(0, 0.7, 1.05)` for a stand 2 blocks south.
#[test]
fn the_mace_smash_pushes_an_armor_stand() {
    let mut arena = Arena::new(Some(stack("mace")), false);
    let stand = arena
        .state
        .summon_entity("minecraft:armor_stand", Vec3::new(2.5, -60.0, 2.5), None)
        .unwrap();
    arena.take_all();
    let mut attacker = arena.attacker(1.0);
    attacker.fall_distance = 3.0;
    attacker.on_ground = false;
    arena.hit_with(&attacker, VICTIM);
    let entity = arena
        .state
        .block_changes
        .context
        .entities
        .get(stand)
        .unwrap();
    assert!(
        (entity.base.motion.z - 1.05).abs() < 1e-3 && (entity.base.motion.y - 0.7).abs() < 1e-3,
        "the stand was pushed: {:?}",
        entity.base.motion
    );
    assert!(entity.base.needs_sync, "the motion goes to its viewers");
}

/// `MaceItem.hurtEnemy`: the smash sound reads the victim mob's own `onGround` — a
/// grounded zombie smashed from a heavy fall plays `smash_ground_heavy`, not `smash_air`.
#[test]
fn the_mace_smash_sound_reads_the_mob_victim_on_ground() {
    let mut arena = Arena::new(Some(stack("mace")), false);
    let zombie = arena
        .state
        .summon_entity(
            "minecraft:zombie",
            Vec3::new(2.5, -60.0, 0.5),
            // With NBT, though empty, it brings no chicken to ride.
            Some(&plank_nbt::Compound::new()),
        )
        .unwrap();
    arena.ticks(3);
    let entity = arena
        .state
        .block_changes
        .context
        .entities
        .get(zombie)
        .unwrap();
    assert!(entity.base.on_ground, "the zombie settled on the floor");
    arena.take_all();
    let mut attacker = arena.attacker(1.0);
    attacker.fall_distance = 6.0;
    attacker.on_ground = false;
    let (facts, _) = arena.state.mob_facts(zombie).unwrap();
    let bounding_box = arena
        .state
        .block_changes
        .context
        .entities
        .get(zombie)
        .unwrap()
        .base
        .bounding_box();
    let target = TargetSnapshot {
        target: EntityRef::Stored(zombie),
        bounding_box,
        living: true,
        part: false,
        attackable: true,
        facts: Some(facts),
    };
    let effects = attack::attack(&attacker, &target, &mut JavaRandom::new(5));
    arena.state.apply_attack(ATTACKER, effects);
    let mut names = sound_names(&arena.take(ATTACKER));
    names.extend(sound_names(&arena.take(OBSERVER)));
    assert!(
        names
            .iter()
            .any(|name| name == "item.mace.smash_ground_heavy"),
        "{names:?}"
    );
}

/// 26.4 `Player.causeExtraKnockback`: the sync condition is
/// `getControllingPassengerOrSelf() instanceof ServerPlayer`, so a ridden horse's
/// knocked motion goes straight to its rider (with the horse's id), the hurt mark
/// clears and the pre-attack motion is restored. On 26.3 the horse keeps the knocked
/// motion and its trackers sync it later.
#[test]
fn ridden_mount_knockback_syncs_to_the_rider_on_26_4() {
    fn run(version: plank_data::GameVersion) -> (Vec<Vec3>, Vec3, Vec3) {
        plank_data::game_data::with_version(version, || {
            let mut arena = Arena::new(Some(stack("diamond_sword")), false);
            let mut nbt = plank_nbt::Compound::new();
            nbt.insert("NoAI", plank_nbt::Tag::Byte(1));
            nbt.insert("PersistenceRequired", plank_nbt::Tag::Byte(1));
            let horse = arena
                .state
                .summon_entity("minecraft:horse", Vec3::new(2.5, -60.0, 0.5), Some(&nbt))
                .unwrap();
            let rider_id = arena.entity_id(VICTIM);
            {
                let entity = arena
                    .state
                    .block_changes
                    .context
                    .entities
                    .get_mut(horse)
                    .unwrap();
                entity.base.passenger_ids.push(rider_id);
                let EntityKind::Mob(mob) = &mut entity.kind else {
                    panic!("not a mob");
                };
                mob.mob
                    .equipment
                    .set(EquipmentSlot::Saddle, stack("saddle"));
            }
            arena
                .state
                .players
                .get_mut(&VICTIM)
                .unwrap()
                .set_vehicle(Some(horse));
            arena.ticks(2);
            arena.take_all();
            let before = arena
                .state
                .block_changes
                .context
                .entities
                .get(horse)
                .unwrap()
                .base
                .motion;
            let attacker = arena.attacker(1.0);
            let (facts, _) = arena.state.mob_facts(horse).unwrap();
            let bounding_box = arena
                .state
                .block_changes
                .context
                .entities
                .get(horse)
                .unwrap()
                .base
                .bounding_box();
            let target = TargetSnapshot {
                target: EntityRef::Stored(horse),
                bounding_box,
                living: true,
                part: false,
                attackable: true,
                facts: Some(facts),
            };
            let effects = attack::attack(&attacker, &target, &mut JavaRandom::new(5));
            arena.state.apply_attack(ATTACKER, effects);
            let sent = motions(&arena.take(VICTIM), horse);
            let after = arena
                .state
                .block_changes
                .context
                .entities
                .get(horse)
                .unwrap()
                .base
                .motion;
            (sent, before, after)
        })
    }
    let (sent, before, after) = run(plank_data::GameVersion::V26_4);
    assert_eq!(sent.len(), 1, "the rider got the horse's knocked motion");
    assert!(
        sent[0].x > 0.3,
        "knocked away from the attacker: {:?}",
        sent[0]
    );
    assert!(
        close(after, before),
        "the mount's motion is restored: {after:?} from {before:?}"
    );
    let (sent, before, after) = run(plank_data::GameVersion::V26_3);
    assert!(sent.is_empty(), "26.3 sends nothing to the rider at once");
    assert!(
        !close(after, before),
        "26.3 keeps the knocked motion: {after:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// The attacker's and the victim's ground: the one `onGround` field of the official server,
// written by the move packet and by the player's own server tick (`facts_on_ground`).
// ---------------------------------------------------------------------------------------------

/// Teleports `connection` to `at` and confirms it, so its move packets count; then rests it.
fn rest(arena: &mut Arena, connection: ConnectionId, at: (f64, f64, f64), yaw: f32) {
    arena.take_all();
    let name = arena.player(connection).name().to_owned();
    let (x, y, z) = at;
    console(&mut arena.state, &format!("tp {name} {x} {y} {z} {yaw} 0"));
    let teleport_id = decoded::<play::PlayerPosition>(&arena.take(connection))
        .last()
        .unwrap()
        .teleport_id;
    send(
        &mut arena.state,
        connection,
        play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
            teleport_id,
            x,
            y,
            z,
            yaw,
            pitch: 0.0,
        }),
    );
    arena.ticks(30);
    arena.reset_victims();
    arena.take_all();
}

/// One client tick of `connection`: a move to `at`, never claiming the ground.
fn walk(arena: &mut Arena, connection: ConnectionId, (x, y, z): (f64, f64, f64)) {
    send(
        &mut arena.state,
        connection,
        play::Serverbound::MovePlayerPos(play::MovePlayerPos { x, y, z, flags: 0 }),
    );
    send(
        &mut arena.state,
        connection,
        play::Serverbound::ClientTickEnd(play::ClientTickEnd),
    );
}

/// The Attacker's `attack` packet on the Victim: the sounds it and the Observer hear.
fn attack_packet(arena: &mut Arena) -> Vec<String> {
    let victim = arena.entity_id(VICTIM);
    arena.take_all();
    send(
        &mut arena.state,
        ATTACKER,
        play::Serverbound::Attack(play::Attack {
            entity_id: VarInt(victim),
        }),
    );
    let mut names = sound_names(&arena.take(ATTACKER));
    names.extend(sound_names(&arena.take(OBSERVER)));
    names
}

fn heard(names: &[String], sound: &str) -> bool {
    names.iter().any(|name| name == sound)
}

/// The Attacker with a sword, fallen two blocks onto the floor by move packets that never
/// claim the ground; `ticks` server ticks pass before it attacks.
fn fall_to_the_floor_and_attack(ticks: usize) -> Vec<String> {
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    rest(&mut arena, ATTACKER, (0.5, -60.0, 0.5), -90.0);
    walk(&mut arena, ATTACKER, (0.5, -58.0, 0.5));
    walk(&mut arena, ATTACKER, (0.5, -60.0, 0.5));
    arena.ticks(ticks);
    attack_packet(&mut arena)
}

/// No server tick between the last move and the attack: the client's flag is the ground, so
/// the hit is critical and does not sweep.
#[test]
fn an_attack_before_the_next_server_tick_reads_the_client_flag() {
    let names = fall_to_the_floor_and_attack(0);
    assert!(heard(&names, "entity.player.attack.crit"), "{names:?}");
    assert!(!heard(&names, "entity.player.attack.sweep"), "{names:?}");
}

/// `Player.canCriticalAttack` and `isSweepAttack` read `onGround()`, which the player's own
/// server tick sets when its travel meets the floor: no critical, and the sword sweeps.
#[test]
fn a_server_tick_at_the_floor_ends_the_critical_and_allows_the_sweep() {
    let names = fall_to_the_floor_and_attack(10);
    assert!(!heard(&names, "entity.player.attack.crit"), "{names:?}");
    assert!(heard(&names, "entity.player.attack.sweep"), "{names:?}");
}

/// [`a_server_tick_at_the_floor_ends_the_critical_and_allows_the_sweep`] in 26.4.
#[test]
fn a_server_tick_at_the_floor_ends_the_critical_and_allows_the_sweep_26_4() {
    plank_data::game_data::with_version(
        plank_data::GameVersion::V26_4,
        a_server_tick_at_the_floor_ends_the_critical_and_allows_the_sweep,
    );
}

/// Ticks between two move packets far above the ground change nothing: the fall of those
/// ticks does not reach the floor. Both versions.
#[test]
fn a_jump_attack_well_above_the_ground_is_critical() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut arena = Arena::new(Some(stack("diamond_sword")), false);
            rest(&mut arena, ATTACKER, (0.5, -60.0, 0.5), -90.0);
            walk(&mut arena, ATTACKER, (0.5, -56.0, 0.5));
            walk(&mut arena, ATTACKER, (0.5, -58.0, 0.5));
            arena.ticks(8);
            let names = attack_packet(&mut arena);
            assert!(
                heard(&names, "entity.player.attack.crit"),
                "{version:?} {names:?}"
            );
        });
    }
}

/// A high ping: several server ticks pass between two move packets. Each tick moves the
/// player from the last packet's position by the motion, which gravity and drag keep
/// changing, and puts it back; the ground is met in exactly the ticks whose fall is longer
/// than the height left, and a tick that met it starts the motion again. Here the jump's 0.42
/// and a quarter block: the ticks 10 and 14, not the ones between.
#[test]
fn server_ticks_between_two_moves_reach_the_ground_as_the_fall_grows() {
    const HEIGHT: f64 = 0.25;
    let mut arena = Arena::new(Some(stack("diamond_sword")), false);
    rest(&mut arena, ATTACKER, (0.5, -60.0, 0.5), -90.0);
    walk(&mut arena, ATTACKER, (0.5, -59.0, 0.5));
    walk(&mut arena, ATTACKER, (0.5, -60.0 + HEIGHT, 0.5));
    let mut motion = f64::from(0.42_f32);
    let mut grounded = Vec::new();
    for tick in 1..=14 {
        let lands = -motion > HEIGHT;
        motion = (if lands { 0.0 } else { motion } - 0.08) * f64::from(0.98_f32);
        arena.ticks(1);
        let attacker = arena.state.attacker_snapshot(ATTACKER, 1.0).unwrap();
        let target = arena.target(VICTIM);
        assert_eq!(attacker.on_ground, lands, "tick {tick}");
        assert_eq!(
            attack::can_critical_attack(&attacker, &target),
            !lands,
            "tick {tick}"
        );
        assert_eq!(attacker.fall_distance, 1.0 - HEIGHT, "tick {tick}");
        if lands {
            grounded.push(tick);
        }
    }
    assert_eq!(grounded, [10, 14]);
}

/// [`server_ticks_between_two_moves_reach_the_ground_as_the_fall_grows`] in 26.4.
#[test]
fn server_ticks_between_two_moves_reach_the_ground_as_the_fall_grows_26_4() {
    plank_data::game_data::with_version(
        plank_data::GameVersion::V26_4,
        server_ticks_between_two_moves_reach_the_ground_as_the_fall_grows,
    );
}

/// The Victim, fallen onto the floor without claiming the ground, then ten server ticks: the
/// jump the first move started is over.
fn a_victim_the_server_has_grounded(weapon: &str) -> Arena {
    let mut arena = Arena::new(Some(stack(weapon)), false);
    rest(&mut arena, VICTIM, (2.5, -60.0, 0.5), 90.0);
    walk(&mut arena, VICTIM, (2.5, -58.0, 0.5));
    walk(&mut arena, VICTIM, (2.5, -60.0, 0.5));
    arena.ticks(10);
    arena.take_all();
    arena
}

/// `MaceItem.hurtEnemy`: the smash sound reads a player victim's `onGround()` too.
#[test]
fn the_mace_smash_sound_reads_the_player_victim_server_ground() {
    let mut arena = a_victim_the_server_has_grounded("mace");
    let mut attacker = arena.attacker(1.0);
    attacker.fall_distance = 6.0;
    attacker.on_ground = false;
    arena.hit_with(&attacker, VICTIM);
    let names = sound_names(&arena.take(OBSERVER));
    assert!(heard(&names, "item.mace.smash_ground_heavy"), "{names:?}");
}

/// [`the_mace_smash_sound_reads_the_player_victim_server_ground`] in 26.4.
#[test]
fn the_mace_smash_sound_reads_the_player_victim_server_ground_26_4() {
    plank_data::game_data::with_version(
        plank_data::GameVersion::V26_4,
        the_mace_smash_sound_reads_the_player_victim_server_ground,
    );
}

/// `LivingEntity.knockback` of a player victim lifts it when the server has it on the ground,
/// whatever its last packet claimed.
#[test]
fn knockback_reads_the_player_victim_server_ground() {
    let mut arena = a_victim_the_server_has_grounded("diamond_sword");
    let victim = EntityRef::Player(arena.entity_id(VICTIM));
    let before = arena.body(VICTIM).motion;
    arena.state.knock_back(victim, 0.4, -1.0, 0.0);
    let after = arena.body(VICTIM).motion;
    assert!(
        (after.y - (before.y / 2.0 + 0.4).min(0.4)).abs() < 1e-9,
        "{before:?} to {after:?}"
    );
}
