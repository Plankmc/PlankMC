//! Player rules through packets, console commands and ticks: the spectator camera, what a
//! rider picks up, mounts that throw their riders under water, fire on invulnerable players,
//! the armour cover of an invisible player and shoulder parrots leaving on damage.
//!
//! Alex (connection 1) acts, Bea (connection 2) watches or serves as the control. The world
//! has no ground, so the summoned entities float.

#![allow(clippy::float_cmp, reason = "exact positions in tests")]

use std::sync::Arc;
use std::time::Instant;

use plank_game::entity::mob::shoulder::ShoulderData;
use plank_game::entity::{Entity, EntityKind, EntityRef};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{ConnectionId, JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::packets::play::{self, OptionalVarInt, SetCamera, input_flags};
use plank_protocol::types::VarInt;
use plank_protocol::{Decode, Packet};
use plank_types::{BlockPos, Difficulty, GameProfile, Vec3};

use super::super::{Inbound, ServerState};
use super::{Channel, Recorder, pump, state_full, test_ports};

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
        Difficulty::Easy,
        false,
    )
}

struct Scene {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    alex: Recorder,
}

impl Scene {
    /// Alex at (0.5, -60, 0.5) and Bea at (6.5, -60, 0.5), both loaded.
    fn new() -> Self {
        let (mut state, storage, channel) =
            state_full(2, |_| {}, world_info(), |_| {}, test_ports());
        let alex = join(&mut state, &storage, &channel, 1, "Alex");
        join(&mut state, &storage, &channel, 2, "Bea");
        let mut scene = Self {
            state,
            storage,
            channel,
            alex,
        };
        scene.console("tp Alex 0.5 -60 0.5");
        scene.console("tp Bea 6.5 -60 0.5");
        scene.ticks(30);
        scene.clear();
        scene
    }

    fn console(&mut self, line: &str) {
        self.state.handle(
            Inbound::Console {
                line: line.to_owned(),
            },
            Instant::now(),
        );
    }

    fn clear(&self) {
        self.alex.0.lock().expect("recorder").clear();
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            self.state.tick(Instant::now());
            pump(&mut self.state, &self.storage, &self.channel);
        }
    }

    fn send(&mut self, connection: ConnectionId, packet: play::Serverbound) {
        self.state
            .handle(Inbound::Packet { connection, packet }, Instant::now());
    }

    /// The packets of type `P` Alex received since the last clear.
    fn received<P: Packet + Decode>(&self) -> Vec<P> {
        self.alex
            .0
            .lock()
            .expect("recorder")
            .iter()
            .filter_map(|message| match message {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    (id == P::ID).then(|| P::decode(&mut body).ok()).flatten()
                }
                _ => None,
            })
            .collect()
    }

    fn cameras(&self) -> Vec<i32> {
        self.received::<SetCamera>()
            .iter()
            .map(|packet| packet.camera_id.0)
            .collect()
    }

    fn id(&self, connection: ConnectionId) -> i32 {
        self.state.players[&connection].entity_id()
    }

    fn pos(&self, connection: ConnectionId) -> Vec3 {
        self.state.players[&connection].pos()
    }

    /// The only entity of `type_name`.
    fn only(&mut self, type_name: &str) -> i32 {
        let found: Vec<i32> = self
            .state
            .command_entities()
            .into_iter()
            .filter(|entity| entity.type_id.to_string() == type_name)
            .map(|entity| entity.id)
            .collect();
        assert_eq!(found.len(), 1, "{type_name}: {found:?}");
        found[0]
    }

    fn count(&mut self, type_name: &str) -> usize {
        self.state
            .command_entities()
            .into_iter()
            .filter(|entity| entity.type_id.to_string() == type_name)
            .count()
    }

    fn entity(&self, id: i32) -> &Entity {
        self.state
            .block_changes
            .context
            .entities
            .get(id)
            .expect("stored entity")
    }

    /// Makes Alex a spectator watching `target`, as a click on it does.
    fn watch(&mut self, target: i32) {
        self.send(
            1,
            play::Serverbound::SpectatorAction(play::SpectatorAction {
                target: OptionalVarInt(Some(target)),
            }),
        );
    }

    fn shift(&mut self, connection: ConnectionId, held: bool) {
        self.send(
            connection,
            play::Serverbound::PlayerInput(play::PlayerInput {
                flags: if held { input_flags::SHIFT } else { 0 },
            }),
        );
    }

    /// A spectating Alex watching a floating cow two blocks away.
    fn watching_cow() -> (Self, i32) {
        let mut scene = Self::new();
        scene.console("gamemode spectator Alex");
        scene.console("summon minecraft:cow 2.5 -60 0.5 {NoGravity:1b,NoAI:1b}");
        scene.ticks(3);
        let cow = scene.only("minecraft:cow");
        scene.clear();
        scene.watch(cow);
        assert_eq!(scene.cameras(), [cow]);
        scene.clear();
        (scene, cow)
    }

    fn mounted(&self, id: i32) -> bool {
        self.entity(id).base.vehicle.is_some()
    }

    fn water(&mut self) {
        self.console("fill -2 -61 -2 3 -55 3 minecraft:water");
    }
}

fn join(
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
    state.handle(
        Inbound::Packet {
            connection,
            packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
        },
        Instant::now(),
    );
    state.tick(Instant::now());
    pump(state, storage, channel);
    recorder
}

fn in_both_versions(test: impl Fn()) {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, &test);
    }
}

// The spectator camera.

#[test]
fn a_watching_spectator_follows_its_target_and_leaves_with_shift() {
    in_both_versions(|| {
        let (mut scene, _cow) = Scene::watching_cow();
        scene.console("tp @e[type=minecraft:cow] 40.5 -60 0.5");
        scene.ticks(2);
        assert_eq!(scene.pos(1), Vec3::new(40.5, -60.0, 0.5));
        assert!(
            scene
                .received::<play::SetChunkCacheCenter>()
                .iter()
                .any(|center| center.x.0 == 2 && center.z.0 == 0),
            "the chunk view follows the target"
        );
        assert!(scene.cameras().is_empty(), "the camera stays");

        scene.clear();
        scene.shift(1, true);
        scene.ticks(2);
        assert_eq!(scene.cameras(), [scene.id(1)]);
        assert_eq!(scene.received::<play::PlayerPosition>().len(), 1);
        // Its own view again: it no longer follows.
        scene.shift(1, false);
        scene.console("tp @e[type=minecraft:cow] 2.5 -60 0.5");
        scene.ticks(2);
        assert_eq!(scene.pos(1), Vec3::new(40.5, -60.0, 0.5));
    });
}

#[test]
fn the_camera_returns_when_the_target_dies() {
    in_both_versions(|| {
        let (mut scene, _cow) = Scene::watching_cow();
        scene.ticks(3);
        assert!(scene.cameras().is_empty(), "a living target keeps it");
        scene.console("kill @e[type=minecraft:cow]");
        scene.ticks(2);
        assert_eq!(scene.cameras(), [scene.id(1)]);

        // A player target the same way.
        let bea = scene.id(2);
        scene.console("tp Alex 4.5 -60 0.5");
        scene.clear();
        scene.watch(bea);
        scene.ticks(2);
        assert_eq!(scene.cameras(), [bea]);
        assert_eq!(scene.pos(1), scene.pos(2));
        scene.clear();
        scene.console("kill Bea");
        scene.ticks(2);
        assert_eq!(scene.cameras(), [scene.id(1)]);
    });
}

#[test]
fn a_command_teleport_returns_the_camera_first() {
    let (mut scene, _cow) = Scene::watching_cow();
    scene.console("tp Alex 10.5 -60 10.5");
    assert_eq!(scene.cameras(), [scene.id(1)]);
    scene.ticks(3);
    assert_eq!(scene.pos(1), Vec3::new(10.5, -60.0, 10.5));
}

#[test]
fn a_dying_spectator_stops_watching() {
    let (mut scene, _cow) = Scene::watching_cow();
    scene.console("kill Alex");
    assert_eq!(scene.cameras(), [scene.id(1)]);
}

// Pickup while riding.

/// Alex on a camel's back, with a diamond at `item`; whether the diamond is left.
fn diamond_left_at(item: &str) -> usize {
    let mut scene = Scene::new();
    scene.console("summon minecraft:camel 0.5 -60 0.5 {NoGravity:1b,NoAI:1b}");
    scene.ticks(3);
    scene.console("ride Alex mount @e[type=minecraft:camel,limit=1]");
    scene.ticks(3);
    assert!(
        scene.pos(1).y > -59.0,
        "seated well above the ground: {:?}",
        scene.pos(1)
    );
    scene.console(&format!(
        "summon minecraft:item {item} {{Item:{{id:\"minecraft:diamond\",count:1}},NoGravity:1b,PickupDelay:0s}}"
    ));
    scene.ticks(5);
    scene.count("minecraft:item")
}

#[test]
fn a_rider_picks_up_what_lies_at_its_mounts_feet() {
    in_both_versions(|| {
        assert_eq!(diamond_left_at("1.5 -60 0.5"), 0);
        // Below the mount and beyond its side: out of reach.
        assert_eq!(diamond_left_at("1.5 -62 0.5"), 1);
        assert_eq!(diamond_left_at("4.5 -60 0.5"), 1);
    });
}

// Mounts that throw their riders under water.

/// Whether Alex still rides the summoned `vehicle` after water covers them.
fn rider_stays_under_water(vehicle: &str) -> bool {
    let mut scene = Scene::new();
    scene.console(&format!(
        "summon {vehicle} 0.5 -60 0.5 {{NoGravity:1b,NoAI:1b}}"
    ));
    scene.ticks(3);
    scene.console(&format!("ride Alex mount @e[type={vehicle},limit=1]"));
    scene.ticks(3);
    assert!(
        scene.state.players[&1].vehicle().is_some(),
        "mounted in the air"
    );
    scene.water();
    scene.ticks(3);
    scene.state.players[&1].vehicle().is_some()
}

#[test]
fn a_horse_throws_its_rider_under_water() {
    in_both_versions(|| {
        assert!(!rider_stays_under_water("minecraft:horse"));
        assert!(rider_stays_under_water("minecraft:skeleton_horse"));
    });
}

/// Whether a `rider` entity still rides `vehicle` after water covers them.
fn rider_entity_stays_under_water(rider: &str, vehicle: &str) -> bool {
    let mut scene = Scene::new();
    scene.console(&format!(
        "summon {vehicle} 2.5 -60 0.5 {{NoGravity:1b,NoAI:1b}}"
    ));
    scene.console(&format!(
        "summon {rider} 2.5 -60 0.5 {{IsBaby:0b,NoGravity:1b,NoAI:1b}}"
    ));
    scene.ticks(3);
    scene.console(&format!(
        "ride @e[type={rider},limit=1] mount @e[type={vehicle},limit=1]"
    ));
    scene.ticks(3);
    let id = scene.only(rider);
    assert!(scene.mounted(id), "mounted in the air");
    scene.water();
    scene.ticks(3);
    scene.mounted(id)
}

fn zombie_stays_under_water(vehicle: &str) -> bool {
    rider_entity_stays_under_water("minecraft:zombie", vehicle)
}

#[test]
fn a_chicken_throws_a_mob_rider_under_water() {
    in_both_versions(|| {
        assert!(!zombie_stays_under_water("minecraft:chicken"));
        assert!(zombie_stays_under_water("minecraft:skeleton_horse"));
    });
}

#[test]
fn an_armor_stand_is_thrown_off_too() {
    assert!(!rider_entity_stays_under_water(
        "minecraft:armor_stand",
        "minecraft:chicken"
    ));
}

// Fire on invulnerable players.

#[test]
fn a_creative_player_does_not_keep_burning() {
    for block in ["minecraft:lava", "minecraft:fire"] {
        in_both_versions(|| {
            let mut scene = Scene::new();
            scene.console("gamemode creative Alex");
            scene.console("setblock 6 -61 0 minecraft:netherrack");
            scene.console("setblock 0 -61 0 minecraft:netherrack");
            scene.console(&format!("setblock 0 -60 0 {block}"));
            scene.console(&format!("setblock 6 -60 0 {block}"));
            // A fire block first counts the 20 tick grace down.
            scene.ticks(40);
            let bea = &scene.state.players[&2];
            assert!(bea.living().fire_ticks > 100, "{block}: survival burns");
            assert!(bea.living_data().on_fire, "{block}");
            let alex = &scene.state.players[&1];
            assert!(
                alex.living().fire_ticks <= 1,
                "{block}: {}",
                alex.living().fire_ticks
            );
            assert!(!alex.living_data().on_fire, "{block}: no flames shown");

            // Out of the flames and back to survival: nothing is left burning.
            scene.console("setblock 0 -60 0 minecraft:air");
            scene.ticks(1);
            scene.console("gamemode survival Alex");
            scene.ticks(2);
            assert!(scene.state.players[&1].living().fire_ticks <= 0, "{block}");
        });
    }
}

#[test]
fn a_burning_player_switching_to_creative_goes_out() {
    let mut scene = Scene::new();
    scene
        .state
        .players
        .get_mut(&1)
        .expect("alex")
        .living_mut()
        .fire_ticks = 200;
    scene.ticks(1);
    assert!(scene.state.players[&1].living().fire_ticks > 100);
    scene.console("gamemode creative Alex");
    scene.ticks(2);
    assert!(scene.state.players[&1].living().fire_ticks <= 0);
}

// The armour cover of an invisible player.

/// Whether a zombie ten blocks away notices an invisible Alex wearing `armor`.
fn zombie_notices(armor: &[(&str, &str)]) -> bool {
    let mut scene = Scene::new();
    scene.console("time set midnight");
    scene.console("gamemode spectator Bea");
    scene.console("effect give Alex minecraft:invisibility 600 0 true");
    for (slot, item) in armor {
        scene.console(&format!("item replace entity Alex {slot} with {item}"));
    }
    scene.ticks(3);
    scene.console("summon minecraft:zombie 10.5 -60 0.5 {IsBaby:0b,NoGravity:1b}");
    let zombie = scene.only("minecraft:zombie");
    let alex = EntityRef::Player(scene.id(1));
    (0..100).any(|_| {
        scene.ticks(1);
        matches!(&scene.entity(zombie).kind, EntityKind::Mob(mob) if mob.mob.target == Some(alex))
    })
}

#[test]
fn every_armor_piece_of_an_invisible_player_gives_it_away() {
    in_both_versions(|| {
        assert!(!zombie_notices(&[]), "bare: 2.5 blocks");
        assert!(zombie_notices(&[
            ("armor.chest", "minecraft:iron_chestplate"),
            ("armor.legs", "minecraft:iron_leggings"),
            ("armor.feet", "minecraft:iron_boots"),
        ]));
    });
}

// Shoulder parrots.

impl Scene {
    /// Puts a parrot on Alex's left shoulder, landed `ago` ticks ago.
    fn perch(&mut self, ago: i64) {
        let now = self.state.game_time();
        let alex = self.state.players.get_mut(&1).expect("alex");
        alex.set_shoulders(ShoulderData {
            left: Compound::new().with("id", "minecraft:parrot").with(
                "Pos",
                Tag::List(vec![Tag::Double(0.5), Tag::Double(-60.0), Tag::Double(0.5)]),
            ),
            right: Compound::new(),
        });
        alex.set_shoulder_time(now - ago);
    }

    fn perched(&self) -> bool {
        !self.state.players[&1].shoulders().is_empty()
    }
}

/// A perched Alex after `hurt` and a few ticks: the parrot left the shoulder and is in the
/// level.
fn assert_parrot_leaves(name: &str, hurt: impl FnOnce(&mut Scene)) {
    let mut scene = Scene::new();
    scene.perch(100);
    scene.ticks(1);
    assert!(scene.perched(), "{name}: perched before the hurt");
    hurt(&mut scene);
    scene.ticks(3);
    assert!(!scene.perched(), "{name}");
    assert_eq!(scene.count("minecraft:parrot"), 1, "{name}");
}

#[test]
fn any_damage_and_death_take_the_parrot_off_the_shoulder() {
    in_both_versions(|| {
        assert_parrot_leaves("/damage", |scene| scene.console("damage Alex 1"));
        assert_parrot_leaves("/kill", |scene| scene.console("kill Alex"));
        assert_parrot_leaves("lava", |scene| {
            scene.console("setblock 0 -60 0 minecraft:lava");
        });
        assert_parrot_leaves("starving", |scene| {
            let alex = scene.state.players.get_mut(&1).expect("alex");
            alex.living_mut().food.food_level = 0;
            alex.living_mut().food.tick_timer = 79;
        });
        assert_parrot_leaves("another player", |scene| {
            scene.console("tp Bea 2.0 -60 0.5");
            scene.ticks(20);
            scene.perch(100);
            let alex = scene.id(1);
            scene.send(
                2,
                play::Serverbound::Attack(play::Attack {
                    entity_id: VarInt(alex),
                }),
            );
        });
        assert_parrot_leaves("lightning", |scene| {
            scene.console("summon minecraft:lightning_bolt 0.5 -60 0.5");
        });
        assert_parrot_leaves("spectator", |scene| {
            scene.console("gamemode spectator Alex");
        });
    });
}

#[test]
fn a_riptide_launch_shakes_the_parrot_off() {
    let mut scene = Scene::new();
    scene.console("fillbiome -2 -62 -2 2 -55 2 minecraft:plains");
    scene.console("weather rain");
    scene.console(
        "item replace entity Alex weapon.mainhand with minecraft:trident[minecraft:enchantments={\"minecraft:riptide\":1}]",
    );
    scene.ticks(60);
    scene.perch(100);
    scene.send(
        1,
        play::Serverbound::UseItem(play::UseItem {
            hand: play::InteractionHand::MainHand,
            sequence: VarInt(1),
            yaw: 0.0,
            pitch: -90.0,
        }),
    );
    scene.ticks(12);
    assert!(scene.perched(), "charging keeps it");
    scene.send(
        1,
        play::Serverbound::PlayerAction(play::PlayerAction {
            action: play::PlayerActionKind::ReleaseUseItem,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: VarInt(2),
        }),
    );
    assert!(
        scene.state.players[&1].living().spin_attack_ticks > 0,
        "launched"
    );
    assert!(!scene.perched());
}

#[test]
fn a_fresh_or_unhurt_parrot_stays() {
    let mut scene = Scene::new();
    // Within the 20 ticks after landing: a hurt and the spectator switch leave it.
    scene.perch(0);
    scene.console("damage Alex 1");
    scene.console("gamemode spectator Alex");
    scene.ticks(3);
    assert!(scene.perched());

    // A refused hurt leaves a settled one.
    let mut scene = Scene::new();
    scene.console("gamemode creative Alex");
    scene.perch(100);
    scene.console("damage Alex 1");
    scene.ticks(3);
    assert!(scene.perched());
}

// Deaths of creatures.

impl Scene {
    /// The stone field around the origin, its top at y = -60.
    fn field(&mut self) {
        self.console("fill -16 -61 -16 16 -61 16 minecraft:stone");
    }

    /// How many items of `item` lie about.
    fn lying(&self, item: &str) -> i32 {
        self.state
            .block_changes
            .context
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Item(found) if found.stack().item().name() == item => {
                    Some(found.stack().count())
                }
                _ => None,
            })
            .sum()
    }
}

/// Kills one `kind` summoned with `nbt` by `command` and tells how many of `item` it left.
fn left_behind(kind: &str, nbt: &str, item: &str, command: &str) -> i32 {
    let mut scene = Scene::new();
    scene.field();
    scene.console(&format!("summon minecraft:{kind} 3.5 -60 6.5 {{{nbt}}}"));
    scene.ticks(2);
    let type_name = format!("minecraft:{kind}");
    assert_eq!(scene.count(&type_name), 1, "{kind} summoned");
    scene.console(&command.replace("VICTIM", &format!("@e[type={kind},limit=1]")));
    for _ in 0..1500 {
        if scene.count(&type_name) == 0 {
            break;
        }
        scene.ticks(1);
    }
    assert_eq!(scene.count(&type_name), 0, "{kind} died");
    scene.ticks(3);
    scene.lying(item)
}

/// A creature the wither effect kills leaves what any dead creature leaves.
#[test]
fn a_creature_killed_by_the_wither_effect_leaves_its_drops() {
    let cases = [
        ("cow", "NoAI:1b", "minecraft:beef"),
        ("chicken", "NoAI:1b", "minecraft:chicken"),
        (
            "husk",
            "NoAI:1b,equipment:{mainhand:{id:\"minecraft:diamond\",count:1}},drop_chances:{mainhand:2.0f}",
            "minecraft:diamond",
        ),
    ];
    let mut found = Vec::new();
    for (kind, nbt, item) in cases {
        let control = left_behind(kind, nbt, item, "damage VICTIM 100 minecraft:wither");
        assert!(control > 0, "{kind} killed by one blow");
        let effect = left_behind(kind, nbt, item, "effect give VICTIM minecraft:wither 600 1");
        found.push((kind, control, effect));
    }
    assert!(found.iter().all(|(_, _, effect)| *effect > 0), "{found:?}");
}
