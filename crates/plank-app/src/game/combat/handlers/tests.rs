//! Combat input through the game loop (M10 design D35, D36, D38; S17, S20): an attacker
//! (Alpha, connection 1) and a victim and observer (Bravo, connection 2).
//!
//! An accepted attack shows in the attacker's attack ticker: `onAttack` resets it to 0, while a
//! refused one leaves it counting (the melee resolver's effects are MR's).

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_data::entities::entity_type_id;
use plank_game::combat::strength::StrengthEvent;
use plank_game::entity::item::SpawnSpec;
use plank_game::entity::static_entity::StaticEntity;
use plank_game::entity::{Entity, EntityBase, EntityKind, EntityRef};
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::packets::play::{
    self, EntityDataValue, EntityEvent, OptionalVarInt, SetCamera, SetEntityData, SetEquipment,
    SwingAnimation,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{Decode, Packet, encode_packet};
use plank_types::{BlockPos, Difficulty, GameProfile, TextComponent, Vec3};

use super::super::super::Inbound;
use super::super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
use super::*;

/// Shared flags (index 0) and the pose (index 6).
const FLAGS: u8 = 0;
const POSE: u8 = 6;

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
    alpha: Recorder,
    bravo: Recorder,
}

impl Scene {
    /// Alpha at (0.5, -60, 0.5), Bravo at `bravo_x` on the same line; both loaded, strength
    /// charged, recordings cleared.
    fn new(bravo_x: f64) -> Self {
        let (mut state, storage, channel) =
            state_full(2, |_| {}, world_info(), |_| {}, test_ports());
        let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
        let bravo = join(&mut state, &storage, &channel, 2, "Bravo");
        let mut scene = Self {
            state,
            storage,
            channel,
            alpha,
            bravo,
        };
        scene.console("tp Alpha 0.5 -60 0.5 -90 0");
        scene.console(&format!("tp Bravo {bravo_x} -60 0.5"));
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
        self.alpha.0.lock().unwrap().clear();
        self.bravo.0.lock().unwrap().clear();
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

    fn attack(&mut self, target: i32) {
        self.send(
            1,
            play::Serverbound::Attack(play::Attack {
                entity_id: VarInt(target),
            }),
        );
    }

    fn interact(&mut self, connection: ConnectionId, target: i32, sneaking: bool) {
        self.send(
            connection,
            play::Serverbound::Interact(play::Interact {
                entity_id: VarInt(target),
                hand: play::InteractionHand::MainHand,
                location: LpVec3(Vec3::new(0.0, 1.0, 0.0)),
                using_secondary_action: sneaking,
            }),
        );
    }

    fn id(&self, connection: ConnectionId) -> i32 {
        self.state.players[&connection].entity_id()
    }

    fn ticker(&self) -> i32 {
        self.state.tracking.attack_strength(1).ticker
    }

    /// Resets Alpha's tickers and lets `ticks` ticks pass.
    fn charge(&mut self, ticks: usize) {
        self.state.tracking.strength_event(1, StrengthEvent::Punch);
        self.ticks(ticks);
    }

    fn hold(&mut self, connection: ConnectionId, stack: ItemStack) {
        let player = self.state.players.get_mut(&connection).unwrap();
        let selected = usize::from(player.inventory().items.selected());
        player.inventory_mut().items.set_stack(selected, stack);
    }

    /// A static entity of `type_name` at `pos`, paired with its viewers.
    fn add_static(&mut self, type_name: &str, pos: Vec3, width: f32, height: f32) -> i32 {
        let type_id = i32::from(entity_type_id(type_name).unwrap());
        let mut base = EntityBase::new(0, 0, type_id, pos, width, height);
        // The test world has no ground: a stand would fall out of reach.
        base.no_gravity = true;
        let entity = Entity {
            base,
            kind: EntityKind::Static(StaticEntity {
                raw: Compound::new().with("id", type_name),
            }),
        };
        self.state.add_store_entity(entity)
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
    state.tick(Instant::now());
    recorder
}

fn stack(name: &str) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), 1)
}

fn decoded<P: Packet + Decode>(recorder: &Recorder) -> Vec<P> {
    recorder
        .0
        .lock()
        .unwrap()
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

/// Whether the recorder's last two messages are a `Disconnect` with `reason` and `Close`.
fn kicked_with(recorder: &Recorder, reason: TextComponent) -> bool {
    let expected = Bytes::from(encode_packet(&play::Disconnect { reason }).unwrap());
    let messages = recorder.0.lock().unwrap();
    messages.len() >= 2
        && messages[messages.len() - 2] == Outbound::Packet(expected)
        && messages[messages.len() - 1] == Outbound::Close
}

fn closed(recorder: &Recorder) -> bool {
    recorder.0.lock().unwrap().contains(&Outbound::Close)
}

/// The values of entity `id`'s synched index `index` in the recorder.
fn data_values(recorder: &Recorder, id: i32, index: u8) -> Vec<EntityDataValue> {
    decoded::<SetEntityData>(recorder)
        .into_iter()
        .filter(|data| data.entity_id.0 == id)
        .flat_map(|data| data.items)
        .filter(|item| item.index == index)
        .map(|item| item.value)
        .collect()
}

#[test]
fn paper_immobile_and_self_kick() {
    // Attacking oneself kicks with Paper's literal text.
    let mut scene = Scene::new(2.5);
    let own = scene.id(1);
    scene.attack(own);
    assert!(kicked_with(
        &scene.alpha,
        TextComponent::text("Cannot interact with self!")
    ));

    // Interacting with oneself too, unless a spectator.
    let mut scene = Scene::new(2.5);
    let own = scene.id(1);
    scene.console("gamemode spectator Alpha");
    scene.ticks(1);
    scene.clear();
    scene.interact(1, own, false);
    assert!(
        !closed(&scene.alpha),
        "a spectator may interact with itself"
    );
    scene.console("gamemode survival Alpha");
    scene.ticks(1);
    scene.interact(1, own, false);
    assert!(kicked_with(
        &scene.alpha,
        TextComponent::text("Cannot interact with self!")
    ));

    // A dead (immobile) player is ignored before the self check.
    let mut scene = Scene::new(2.5);
    let own = scene.id(1);
    scene.state.players.get_mut(&1).unwrap().living_mut().health = 0.0;
    scene.attack(own);
    scene.interact(1, own, false);
    assert!(!closed(&scene.alpha));
}

#[test]
fn attack_range_survival_creative() {
    // S20: eye-to-box 5.9 hits, 6.1 does nothing in survival.
    for (x, hits) in [(6.7, true), (6.9, false)] {
        let mut scene = Scene::new(x);
        let bravo = scene.id(2);
        scene.attack(bravo);
        assert_eq!(scene.ticker() == 0, hits, "survival at x = {x}");
        assert!(!closed(&scene.alpha));
    }
    // 7.9 and 8.1 with the creative entity range (3 + 2).
    for (x, hits) in [(8.7, true), (8.9, false)] {
        let mut scene = Scene::new(x);
        scene.console("gamemode creative Alpha");
        scene.ticks(2);
        let bravo = scene.id(2);
        scene.attack(bravo);
        assert_eq!(scene.ticker() == 0, hits, "creative at x = {x}");
    }
    // A missing id is silent.
    let mut scene = Scene::new(2.5);
    scene.attack(999_999);
    assert_ne!(scene.ticker(), 0);
    assert!(!closed(&scene.alpha));
}

/// A player hit, then an environmental death (`/damage` with no entity) still credits the
/// recent attacker: `ServerPlayer.die` reads `getKillCredit` for the victim's `killed_by`,
/// the attacker's `player_kills` and the `entity_killed_player` trigger.
#[test]
fn an_environmental_death_credits_the_recent_player_attacker() {
    use plank_game::stat::{StatKey, StatKind, custom};

    let mut scene = Scene::new(1.0);
    let bravo = scene.id(2);
    scene.attack(bravo);
    scene.ticks(12);
    scene.console("damage Bravo 100 minecraft:generic");
    scene.ticks(2);
    assert!(scene.state.players[&2].is_dead());
    assert_eq!(
        scene.state.players[&1]
            .stats()
            .get(&StatKey::custom(custom::PLAYER_KILLS)),
        1,
        "the attacker's player_kills"
    );
    assert_eq!(
        scene.state.players[&2].stats().get(&StatKey::new(
            StatKind::KilledBy,
            "minecraft:player".to_owned()
        )),
        1,
        "the victim's killed_by"
    );
}

/// Kill credit resolves the mob in the level at the death moment: a creeper that
/// hurt Bravo and is gone by the death (its explosion discarded it) leaves no
/// killer — no `killed_by` statistic and no invented type.
#[test]
fn a_gone_creeper_leaves_no_killer() {
    use plank_game::stat::{StatKey, StatKind};

    let mut scene = Scene::new(2.5);
    scene.console("summon minecraft:creeper 2 -60 0");
    scene.ticks(2);
    scene.console(
        "damage Bravo 5 minecraft:mob_attack by @e[type=minecraft:creeper,limit=1,distance=..10]",
    );
    scene.ticks(2);
    scene.console("kill @e[type=minecraft:creeper]");
    // Past the death animation: the creeper is out of the level (officially its
    // explosion discards it at once).
    scene.ticks(25);
    scene.console("damage Bravo 100 minecraft:generic");
    scene.ticks(2);
    assert!(scene.state.players[&2].is_dead());
    for kind in ["minecraft:creeper", "minecraft:unknown"] {
        assert_eq!(
            scene.state.players[&2]
                .stats()
                .get(&StatKey::new(StatKind::KilledBy, kind.to_owned())),
            0,
            "no killed_by {kind} for a gone creeper"
        );
    }
}

/// A creeper whose explosion kills Bravo directly: the creeper is still in the
/// level when Bravo dies, so the kill credit names it.
#[test]
fn a_creeper_explosion_kill_names_the_creeper() {
    use plank_game::stat::{StatKey, StatKind};

    let mut scene = Scene::new(2.5);
    scene.console("summon minecraft:creeper 2 -60 0");
    scene.ticks(2);
    scene.console(
        "damage Bravo 100 minecraft:explosion by @e[type=minecraft:creeper,limit=1,distance=..10]",
    );
    scene.ticks(2);
    assert!(scene.state.players[&2].is_dead());
    assert_eq!(
        scene.state.players[&2].stats().get(&StatKey::new(
            StatKind::KilledBy,
            "minecraft:creeper".to_owned()
        )),
        1,
        "the victim's killed_by creeper"
    );
}

/// A creeper's own blast: it has left the level when Bravo's hurt is applied, yet the hurt
/// still knows it, as the official damage source holds the entity. The message names both,
/// the creeper is the attacker of the fight and the death counts it.
#[test]
fn a_gone_creepers_blast_still_names_it() {
    use plank_game::stat::{StatKey, StatKind};
    use plank_protocol::packets::play::PlayerCombatKill;

    for lethal in [false, true] {
        let mut scene = Scene::new(2.5);
        if lethal {
            scene.console("damage Bravo 19 minecraft:generic");
            scene.ticks(25);
        }
        scene.console("summon minecraft:creeper 4 -60 0 {ignited:1b,Fuse:1s}");
        scene.bravo.0.lock().unwrap().clear();
        scene.ticks(4);
        let bravo = &scene.state.players[&2];
        if !lethal {
            assert!(!bravo.is_dead());
            assert!(bravo.living().health < 20.0, "the blast hurt");
            assert!(bravo.living().combat.in_combat, "the fight");
            continue;
        }
        assert!(bravo.is_dead());
        let creeper = StatKey::new(StatKind::KilledBy, "minecraft:creeper".to_owned());
        assert_eq!(bravo.stats().get(&creeper), 1, "killed_by");
        let screen = decoded::<PlayerCombatKill>(&scene.bravo);
        let message = format!("{:?}", screen.first().expect("the death screen").message);
        for part in ["death.attack.explosion.player", "entity.minecraft.creeper"] {
            assert!(message.contains(part), "{message}");
        }
    }
}

/// A falling block's hurt reaches the player after the block entity has gone. With the entity
/// still known, the message is the block's plain one even after a fight with a player, not
/// the `.player` form of a source nobody stands behind.
#[test]
fn a_gone_falling_blocks_hurt_keeps_its_message() {
    use plank_protocol::packets::play::PlayerCombatKill;

    // Each falls onto Bravo from six blocks up: an anvil set into the air, and a stalactite
    // whose ceiling is taken away.
    let anvil: &[&str] = &["setblock 2 -54 0 minecraft:anvil"];
    let stalactite: &[&str] = &[
        "setblock 2 -53 0 minecraft:stone",
        "setblock 2 -54 0 minecraft:pointed_dripstone[vertical_direction=down]",
        "setblock 2 -53 0 minecraft:air",
    ];
    for (commands, key) in [
        (anvil, "death.attack.anvil"),
        (stalactite, "death.attack.fallingStalactite"),
    ] {
        let mut scene = Scene::new(2.5);
        // Something to land on: the scene's world is empty.
        scene.console("setblock 2 -61 0 minecraft:stone");
        scene.console("damage Bravo 19 minecraft:generic");
        scene.ticks(25);
        // A blow of Alpha's gives it the kill credit, which the `.player` form would name.
        let bravo = scene.id(2);
        scene.console("effect give Bravo minecraft:resistance 1 4 true");
        scene.attack(bravo);
        scene.ticks(25);
        scene.bravo.0.lock().unwrap().clear();
        for command in commands {
            scene.console(command);
        }
        scene.ticks(40);
        assert!(scene.state.players[&2].is_dead(), "{key} did not kill");
        let screen = decoded::<PlayerCombatKill>(&scene.bravo);
        let message = format!("{:?}", screen.first().expect("the death screen").message);
        assert!(message.contains(key), "{message}");
        assert!(!message.contains(&format!("{key}.player")), "{message}");
    }
}

/// A zombie that hurt Bravo and was killed before Bravo dies to fire within the
/// memory window leaves no killer.
#[test]
fn a_killed_zombie_leaves_no_killer() {
    use plank_game::stat::{StatKey, StatKind};

    let mut scene = Scene::new(2.5);
    scene.console("summon minecraft:zombie 2 -60 0");
    scene.ticks(2);
    scene.console(
        "damage Bravo 5 minecraft:mob_attack by @e[type=minecraft:zombie,limit=1,distance=..10]",
    );
    scene.ticks(2);
    scene.console("kill @e[type=minecraft:zombie]");
    // Past the death animation: the zombie is out of the level.
    scene.ticks(25);
    scene.console("damage Bravo 100 minecraft:in_fire");
    scene.ticks(2);
    assert!(scene.state.players[&2].is_dead());
    assert_eq!(
        scene.state.players[&2].stats().get(&StatKey::new(
            StatKind::KilledBy,
            "minecraft:zombie".to_owned()
        )),
        0,
        "no killed_by for a killed zombie"
    );
}

/// A living zombie that hurt Bravo: a fall death within the memory window still
/// credits the zombie.
#[test]
fn a_living_zombie_is_the_killer() {
    use plank_game::stat::{StatKey, StatKind};

    let mut scene = Scene::new(2.5);
    scene.console("summon minecraft:zombie 2 -60 0");
    scene.ticks(2);
    scene.console(
        "damage Bravo 5 minecraft:mob_attack by @e[type=minecraft:zombie,limit=1,distance=..10]",
    );
    scene.ticks(2);
    scene.console("damage Bravo 100 minecraft:generic");
    scene.ticks(2);
    assert!(scene.state.players[&2].is_dead());
    assert_eq!(
        scene.state.players[&2].stats().get(&StatKey::new(
            StatKind::KilledBy,
            "minecraft:zombie".to_owned()
        )),
        1,
        "the victim's killed_by zombie"
    );
}

#[test]
fn interact_range_strict() {
    let target = [6.0, -60.0, 0.0, 7.0, -58.0, 1.0];
    let eye = |x: f64| Vec3::new(x, -59.0, 0.5);
    // Range 3 + 3: exactly 6 away is out (strict), a hair closer is in.
    assert!(!within_interaction(3.0, eye(0.0), &target));
    assert!(within_interaction(3.0, eye(1e-9), &target));
    // The creative range (5 + 3).
    assert!(within_interaction(5.0, eye(-1.9), &target));
    assert!(!within_interaction(5.0, eye(-2.0), &target));
    // The attack range is inclusive at max + 3.
    assert!(within_attack_range(
        &ItemStack::EMPTY,
        false,
        3.0,
        eye(0.0),
        &target
    ));
    assert!(!within_attack_range(
        &ItemStack::EMPTY,
        false,
        3.0,
        eye(-1e-9),
        &target
    ));
}

#[test]
fn invalid_entity_kick() {
    let mut scene = Scene::new(2.5);
    let item = scene
        .state
        .spawn_item(
            stack("minecraft:stone"),
            &SpawnSpec {
                pos: [2.5, -60.0, 0.5],
                motion: [0.0; 3],
                pickup_delay: 32767,
                thrower: None,
            },
        )
        .unwrap();
    // Interacting with an item is silent.
    scene.interact(1, item, false);
    assert!(!closed(&scene.alpha));
    scene.attack(item);
    assert!(kicked_with(
        &scene.alpha,
        TextComponent::translatable("multiplayer.disconnect.invalid_entity_attacked", vec![])
    ));
}

/// M11d MC/BT: a right-click on an empty minecart or boat mounts the player through the
/// normal interact packet (a sneaking click does not), and the tracker sends the vehicle's
/// passenger list.
#[test]
fn interact_mounts_an_empty_vehicle() {
    let mut scene = Scene::new(2.5);
    let cart = scene
        .state
        .summon_entity("minecraft:minecart", Vec3::new(2.0, -60.0, 0.5), None)
        .unwrap();
    let boat = scene
        .state
        .summon_entity("minecraft:oak_boat", Vec3::new(1.5, -60.0, 0.5), None)
        .unwrap();
    // A sneaking click does not mount.
    scene.interact(1, cart, true);
    assert_eq!(scene.state.players[&1].vehicle(), None);
    // A normal click mounts the cart.
    scene.interact(1, cart, false);
    let player_id = scene.id(1);
    assert_eq!(scene.state.players[&1].vehicle(), Some(cart));
    assert!(
        scene
            .state
            .block_changes
            .context
            .entities
            .get(cart)
            .unwrap()
            .base
            .passenger_ids
            .contains(&player_id)
    );
    scene.ticks(2);
    assert_eq!(
        scene
            .state
            .block_changes
            .context
            .entities
            .get(cart)
            .unwrap()
            .base
            .passenger_ids,
        vec![player_id],
        "the mount survives the tick"
    );
    let sent: Vec<play::SetPassengers> = decoded(&scene.alpha);
    assert!(
        sent.iter().any(|packet| packet.vehicle.0.eq(&cart)
            && packet.passengers.iter().map(|v| v.0).eq([player_id])),
        "{sent:?}"
    );
    // The boat takes the player too (the shared path), moving it off the cart.
    scene.interact(1, boat, false);
    assert_eq!(scene.state.players[&1].vehicle(), Some(boat));
    // A chest minecart is a container, not a seat: no mount.
    let chest = scene
        .state
        .summon_entity("minecraft:chest_minecart", Vec3::new(2.5, -60.0, 0.5), None)
        .unwrap();
    scene.interact(2, chest, false);
    assert_eq!(scene.state.players[&2].vehicle(), None);
    // A furnace minecart takes coal: the hand item is consumed and the fuel set.
    let furnace = scene
        .state
        .summon_entity(
            "minecraft:furnace_minecart",
            Vec3::new(2.0, -60.0, 0.5),
            None,
        )
        .unwrap();
    scene.hold(1, stack("minecraft:coal"));
    scene.interact(1, furnace, false);
    assert_eq!(scene.state.players[&1].main_hand_stack().count(), 0);
    let blocks = scene.state.level_blocks();
    assert_eq!(
        plank_game::entity::vehicle::furnace_minecart::fuel(&blocks, furnace),
        plank_game::entity::vehicle::furnace_minecart::FUEL_TICKS_PER_ITEM
    );
}

/// 26.4 `Player.interactOn` refuses an entity interaction while the held item is on
/// cooldown (26.3 has no check there) - but a spectator comes first in the official method:
/// a spectator opens the menu of a container vehicle even with a cooling item in hand.
#[test]
fn an_item_on_cooldown_refuses_the_interaction_in_26_4() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut scene = Scene::new(2.5);
            let cart = scene
                .state
                .summon_entity("minecraft:minecart", Vec3::new(2.0, -60.0, 0.5), None)
                .unwrap();
            scene.hold(1, stack("minecraft:chorus_fruit"));
            scene.state.start_cooldown(1, "minecraft:chorus_fruit", 20);
            scene.interact(1, cart, false);
            assert_eq!(
                scene.state.players[&1].vehicle(),
                (version == plank_data::GameVersion::V26_3).then_some(cart),
                "{version:?}"
            );
        });
    }
}

/// `Player.interactOn`'s spectator branch comes before the cooldown check: a spectator with
/// a cooling item still opens a chest minecart's menu (both versions).
#[test]
fn a_spectator_opens_a_container_vehicle_with_a_cooling_item() {
    let mut scene = Scene::new(2.5);
    let chest = scene
        .state
        .summon_entity("minecraft:chest_minecart", Vec3::new(2.5, -60.0, 0.5), None)
        .unwrap();
    scene.console("gamemode spectator Alpha");
    scene.hold(1, stack("minecraft:chorus_fruit"));
    scene.state.start_cooldown(1, "minecraft:chorus_fruit", 20);
    scene.interact(1, chest, false);
    assert!(
        scene.state.players[&1]
            .inventory()
            .menus
            .open_menu()
            .is_some(),
        "the spectator's chest menu"
    );
}

/// M11d MH: right-clicking a chest or hopper minecart opens its container menu (a sneaking
/// click too: `interactWithContainerVehicle` has no secondary-use check), and the cart is
/// not a seat.
#[test]
fn interact_opens_container_minecart_menus() {
    let mut scene = Scene::new(2.5);
    let chest = scene
        .state
        .summon_entity("minecraft:chest_minecart", Vec3::new(2.5, -60.0, 0.5), None)
        .unwrap();
    scene.interact(1, chest, false);
    assert_eq!(scene.state.players[&1].vehicle(), None);
    let menu = scene.state.players[&1]
        .inventory()
        .menus
        .open_menu()
        .expect("the chest menu");
    // The generic 9x3 chest menu: 27 container slots plus the player's 36.
    assert_eq!(menu.core.slots.len(), 63);
    let hopper = scene
        .state
        .summon_entity(
            "minecraft:hopper_minecart",
            Vec3::new(1.5, -60.0, 0.5),
            None,
        )
        .unwrap();
    scene.interact(2, hopper, true);
    let menu = scene.state.players[&2]
        .inventory()
        .menus
        .open_menu()
        .expect("the hopper menu");
    // The hopper menu: 5 container slots plus the player's 36.
    assert_eq!(menu.core.slots.len(), 41);
}

#[test]
fn piercing_weapon_ignores_attack() {
    let mut scene = Scene::new(2.5);
    scene.hold(1, stack("minecraft:diamond_spear"));
    scene.ticks(30);
    let item = scene
        .state
        .spawn_item(
            stack("minecraft:stone"),
            &SpawnSpec {
                pos: [2.5, -60.0, 0.5],
                motion: [0.0; 3],
                pickup_delay: 32767,
                thrower: None,
            },
        )
        .unwrap();
    // The spear check comes before the invalid-entity kick.
    scene.attack(item);
    assert!(!closed(&scene.alpha));
    let bravo = scene.id(2);
    scene.attack(bravo);
    assert_ne!(scene.ticker(), 0, "a spear's attack does nothing");
}

#[test]
fn minimum_attack_charge() {
    let mut charged = stack("minecraft:stick");
    charged.set(
        ComponentType::MINIMUM_ATTACK_CHARGE,
        ComponentValue::Float(1.0),
    );
    let mut scene = Scene::new(2.5);
    scene.hold(1, charged);
    scene.ticks(2);
    let bravo = scene.id(2);
    // Attack speed 1: a delay of 20 ticks.
    scene
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .attributes
        .set_base(plank_game::attribute::definitions::names::ATTACK_SPEED, 1.0);
    scene.charge(1);
    // Delay 20: (1 + 5) / 20 < 1 refuses the attack.
    scene.attack(bravo);
    assert_eq!(scene.ticker(), 1);
    scene.ticks(14);
    // (15 + 5) / 20 = 1 passes.
    scene.attack(bravo);
    assert_eq!(scene.ticker(), 0);
}

#[test]
fn interact_sets_sneak_even_missing() {
    let mut scene = Scene::new(2.5);
    let alpha = scene.id(1);
    scene.interact(1, 999_999, true);
    assert!(data_values(&scene.bravo, alpha, FLAGS).is_empty());
    // The next tracker pass sends the shift flag, the pose follows a tick later (S20).
    scene.ticks(1);
    assert_eq!(
        data_values(&scene.bravo, alpha, FLAGS),
        [EntityDataValue::Byte(2)]
    );
    assert_eq!(
        data_values(&scene.alpha, alpha, FLAGS),
        [EntityDataValue::Byte(2)]
    );
    assert!(data_values(&scene.bravo, alpha, POSE).is_empty());
    scene.clear();
    scene.ticks(1);
    assert_eq!(
        data_values(&scene.bravo, alpha, POSE),
        [EntityDataValue::Pose(5)]
    );
    // Off again, with a real target.
    scene.clear();
    let bravo = scene.id(2);
    scene.interact(1, bravo, false);
    scene.ticks(2);
    assert_eq!(
        data_values(&scene.bravo, alpha, FLAGS),
        [EntityDataValue::Byte(0)]
    );
    assert_eq!(
        data_values(&scene.bravo, alpha, POSE),
        [EntityDataValue::Pose(0)]
    );
}

#[test]
fn static_target_accepted_no_effect() {
    let mut scene = Scene::new(2.5);
    let frame = scene.add_static(
        "minecraft:item_frame",
        Vec3::new(2.5, -60.0, 1.5),
        0.75,
        0.75,
    );
    let stand = scene.add_static(
        "minecraft:armor_stand",
        Vec3::new(2.5, -60.0, -0.5),
        0.5,
        1.975,
    );
    scene.clear();

    // An item frame: a hit hurts it without spending the attack (`skipAttackInteraction`),
    // no kick, nothing sent.
    scene.attack(frame);
    assert!(!closed(&scene.alpha));
    assert!(decoded::<EntityEvent>(&scene.alpha).is_empty());
    assert!(scene.alpha.0.lock().unwrap().is_empty());

    // An armor stand wobbles (event 32) for everyone, no damage_event (D38, S20).
    scene.ticks(30);
    scene.clear();
    scene.attack(stand);
    assert_eq!(scene.ticker(), 0);
    for recorder in [&scene.alpha, &scene.bravo] {
        assert_eq!(
            decoded::<EntityEvent>(recorder),
            [EntityEvent::new(stand, 32)]
        );
        assert!(decoded::<play::DamageEvent>(recorder).is_empty());
    }

    // A creative attacker breaks the stand at once: no wobble.
    scene.console("gamemode creative Alpha");
    scene.ticks(30);
    scene.clear();
    scene.attack(stand);
    assert!(decoded::<EntityEvent>(&scene.bravo).is_empty());
}

/// A map in a frame is a marker on the map's saved data; a hit that knocks the map out of the
/// frame (or breaks the frame) must drop it, or the marker stays where no frame is.
#[test]
fn a_hit_on_a_framed_map_drops_its_marker() {
    use plank_game::map::{MapData, frame_key};

    let mut scene = Scene::new(2.5);
    let frame = scene.add_static(
        "minecraft:item_frame",
        Vec3::new(2.5, -60.0, 1.5),
        0.75,
        0.75,
    );
    let block = BlockPos::new(2, -60, 1);
    let mut map = stack("minecraft:filled_map");
    map.set(ComponentType::MAP_ID, ComponentValue::Int(7));
    {
        let entity = scene
            .state
            .block_changes
            .context
            .entities
            .get_mut(frame)
            .unwrap();
        let EntityKind::Static(stored) = &mut entity.kind else {
            unreachable!("a static entity");
        };
        stored.raw.insert("Facing", plank_nbt::Tag::Byte(3));
        stored.raw.insert(
            "block_pos",
            plank_nbt::Tag::IntArray(vec![block.x, block.y, block.z]),
        );
        stored.set_frame_item(&map);
    }
    let dimension = plank_types::Identifier::parse("minecraft:overworld").unwrap();
    scene
        .state
        .maps
        .insert(7, MapData::fresh(0.5, 0.5, 0, true, false, dimension));
    scene.state.map_ticked_in_frame(1, &map, block, 0, frame);
    assert!(
        scene
            .state
            .maps
            .get(7)
            .unwrap()
            .data
            .frames
            .contains_key(&frame_key(block))
    );
    scene.clear();
    scene.attack(frame);
    let entry = scene.state.maps.get(7).unwrap();
    assert!(entry.data.frames.is_empty());
    assert!(
        entry
            .runtime
            .decorations()
            .all(|(key, _)| key != plank_game::map::frame_entity_key(frame))
    );
}

/// A frame's per-tick synched data (item at index 9, rotation at 10, the same indices in
/// both game versions): filling sends the item alone; each rotate resends the item with the
/// new rotation (Paper re-sets the item before rotating); knocking the item out sends the
/// empty stack. Each action is ticked on its own, as a tracker pass sees it.
#[test]
fn a_frames_item_and_rotation_sync_per_tick() {
    let mut scene = Scene::new(2.5);
    let frame = scene.add_static(
        "minecraft:item_frame",
        Vec3::new(2.5, -60.0, 1.5),
        0.75,
        0.75,
    );
    {
        let entity = scene
            .state
            .block_changes
            .context
            .entities
            .get_mut(frame)
            .unwrap();
        let EntityKind::Static(stored) = &mut entity.kind else {
            unreachable!("a static entity");
        };
        stored.raw.insert("Facing", plank_nbt::Tag::Byte(3));
        stored
            .raw
            .insert("block_pos", plank_nbt::Tag::IntArray(vec![2, -60, 1]));
    }
    scene.ticks(2);
    let apple = stack("minecraft:apple");
    scene.hold(1, apple.clone());
    let packets = |scene: &Scene| -> Vec<Vec<(u8, EntityDataValue)>> {
        decoded::<SetEntityData>(&scene.alpha)
            .into_iter()
            .filter(|data| data.entity_id.0 == frame)
            .map(|data| {
                data.items
                    .into_iter()
                    .map(|item| (item.index, item.value))
                    .collect()
            })
            .collect()
    };
    let item_of = |value: &EntityDataValue| match value {
        EntityDataValue::ItemStack(stack) => {
            plank_items::wire::decode_optional_stack(stack.as_bytes()).unwrap()
        }
        other => panic!("not an item stack: {other:?}"),
    };

    // Fill: the item alone (rotation still at its default).
    scene.clear();
    scene.interact(1, frame, false);
    scene.ticks(1);
    let sent = packets(&scene);
    assert_eq!(sent.len(), 1, "fill sent {sent:?}");
    assert_eq!(sent[0].len(), 1, "fill sent {sent:?}");
    assert_eq!(sent[0][0].0, 9);
    assert_eq!(item_of(&sent[0][0].1), apple);

    // Rotate twice: the item with each new rotation.
    for rotation in [1, 2] {
        scene.clear();
        scene.interact(1, frame, false);
        scene.ticks(1);
        let sent = packets(&scene);
        assert_eq!(sent.len(), 1, "rotate {rotation} sent {sent:?}");
        assert_eq!(sent[0].len(), 2, "rotate {rotation} sent {sent:?}");
        assert_eq!(sent[0][0].0, 9);
        assert_eq!(item_of(&sent[0][0].1), apple);
        assert_eq!(sent[0][1], (10, EntityDataValue::Int(rotation)));
    }

    // Hit the item out: the empty stack, the frame itself stays.
    scene.clear();
    scene.attack(frame);
    scene.ticks(1);
    let sent = packets(&scene);
    assert_eq!(sent.len(), 1, "item out sent {sent:?}");
    assert_eq!(sent[0].len(), 1, "item out sent {sent:?}");
    assert_eq!(sent[0][0].0, 9);
    assert_eq!(item_of(&sent[0][0].1), ItemStack::EMPTY);
}

#[test]
fn different_item_resets_same_item_not() {
    let mut scene = Scene::new(2.5);
    let alpha = scene.id(1);
    scene.hold(1, stack("minecraft:diamond_sword"));
    scene.ticks(30);
    let ticker = scene.ticker();
    // The same item with other damage: no reset at the tick.
    let mut damaged = stack("minecraft:diamond_sword");
    damaged.set(ComponentType::DAMAGE, ComponentValue::Int(100));
    scene.hold(1, damaged);
    scene.ticks(1);
    assert_eq!(scene.ticker(), ticker + 1);
    // A different item, seen by Paper's detection after a packet (here an attack on nothing).
    scene.hold(1, stack("minecraft:iron_sword"));
    scene.clear();
    scene.attack(999_999);
    assert_eq!(scene.ticker(), 0);
    let equipment = decoded::<SetEquipment>(&scene.bravo);
    assert_eq!(
        equipment.len(),
        1,
        "trackers see the new item at packet time"
    );
    assert_eq!(equipment[0].entity_id.0, alpha);
}

#[test]
fn post_action_equipment_detection() {
    let mut scene = Scene::new(2.5);
    let alpha = scene.id(1);
    scene.ticks(1);
    scene.clear();
    // Changed by a command between ticks, the change shows after the next action at once.
    scene.hold(1, stack("minecraft:stick"));
    let bravo = scene.id(2);
    scene.interact(1, bravo, false);
    assert_eq!(
        decoded::<SetEquipment>(&scene.bravo)
            .iter()
            .filter(|e| e.entity_id.0 == alpha)
            .count(),
        1
    );
    assert_eq!(scene.ticker(), 0, "a different item resets at packet time");
    // Nothing new: nothing sent.
    scene.clear();
    scene.attack(bravo);
    assert!(decoded::<SetEquipment>(&scene.bravo).is_empty());
}

#[test]
fn swing_animation_and_effect_durations() {
    let mut scene = Scene::new(2.5);
    let alpha = scene.id(1);
    // A punch: the attack animation to the trackers only, and a reset.
    let state = &mut scene.state;
    state.tracking.punch(1, &mut state.players);
    let swings = decoded::<SwingAnimation>(&scene.bravo);
    assert_eq!(
        swings,
        [SwingAnimation {
            entity_id: VarInt(alpha),
            hand: VarInt(0),
            kind: VarInt(1),
            duration: VarInt(6),
        }]
    );
    assert!(decoded::<SwingAnimation>(&scene.alpha).is_empty());
    assert_eq!(scene.ticker(), 0);
    // A punch in the first half of the swing does not swing but still resets.
    scene.ticks(2);
    scene.clear();
    let state = &mut scene.state;
    state.tracking.punch(1, &mut state.players);
    assert!(decoded::<SwingAnimation>(&scene.bravo).is_empty());
    assert_eq!(scene.ticker(), 0);
    // Haste II shortens it by 2, mining fatigue I lengthens an interaction swing by 2.
    scene.console("effect give Alpha minecraft:haste 60 1");
    scene.ticks(10);
    scene.clear();
    let state = &mut scene.state;
    state.tracking.punch(1, &mut state.players);
    assert_eq!(
        decoded::<SwingAnimation>(&scene.bravo)[0].duration,
        VarInt(4)
    );
    scene.console("effect clear Alpha");
    scene.console("effect give Alpha minecraft:mining_fatigue 60 0");
    scene.ticks(10);
    scene.clear();
    let state = &mut scene.state;
    state.tracking.swing_hand(1, 1, &mut state.players);
    let swing = decoded::<SwingAnimation>(&scene.bravo);
    assert_eq!((swing[0].hand, swing[0].duration), (VarInt(1), VarInt(8)));
    assert_eq!(scene.ticker(), 0, "a started interaction swing resets");
    // A drop's swing leaves the strength alone.
    scene.ticks(10);
    let state = &mut scene.state;
    state.tracking.swing_main_hand(1, &mut state.players);
    assert_eq!(scene.ticker(), 10);
}

#[test]
fn strength_recharges_while_frozen() {
    let mut scene = Scene::new(2.5);
    scene.console("tick freeze");
    scene.charge(7);
    assert_eq!(scene.ticker(), 7, "players tick while frozen (S17)");
    scene.console("tick unfreeze");
}

#[test]
fn spectator_camera() {
    let mut scene = Scene::new(2.5);
    let (alpha, bravo) = (scene.id(1), scene.id(2));
    let watch = |scene: &mut Scene, target: Option<i32>| {
        scene.send(
            1,
            play::Serverbound::SpectatorAction(play::SpectatorAction {
                target: OptionalVarInt(target),
            }),
        );
    };
    // Not a spectator: nothing.
    watch(&mut scene, Some(bravo));
    assert!(decoded::<SetCamera>(&scene.alpha).is_empty());
    scene.console("gamemode spectator Alpha");
    scene.ticks(1);
    scene.clear();
    watch(&mut scene, Some(bravo));
    watch(&mut scene, Some(999_999));
    // `handleSpectatorAction` acts only when the packet names an entity, and `setCamera`
    // only when the camera changes.
    watch(&mut scene, None);
    watch(&mut scene, Some(bravo));
    assert_eq!(
        decoded::<SetCamera>(&scene.alpha),
        [SetCamera {
            camera_id: VarInt(bravo)
        }]
    );
    // Its own id returns the view.
    scene.clear();
    watch(&mut scene, Some(alpha));
    assert_eq!(
        decoded::<SetCamera>(&scene.alpha),
        [SetCamera {
            camera_id: VarInt(alpha)
        }]
    );
}

#[test]
fn wired_resets_punch_drop_and_hotbar() {
    // A punch packet swings for the viewers and resets both tickers.
    let mut scene = Scene::new(2.5);
    scene.send(1, play::Serverbound::Punch(play::Punch));
    assert_eq!(scene.ticker(), 0);
    assert_eq!(decoded::<SwingAnimation>(&scene.bravo).len(), 1);
    // A drop from the hand resets at packet time (S17), even of one item of several.
    scene.hold(1, {
        let mut stones = stack("minecraft:stone");
        stones.set_count(5);
        stones
    });
    scene.ticks(5);
    assert_ne!(scene.ticker(), 0);
    scene.send(
        1,
        play::Serverbound::PlayerAction(play::PlayerAction {
            action: play::PlayerActionKind::DropItem,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: VarInt(0),
        }),
    );
    assert_eq!(scene.ticker(), 0);
    // A hotbar change to a different item resets at packet time; two ticks later: 2.
    scene.ticks(3);
    let player = scene.state.players.get_mut(&1).unwrap();
    player
        .inventory_mut()
        .items
        .set_stack(1, stack("minecraft:iron_sword"));
    scene.ticks(1);
    let before = scene.ticker();
    assert_ne!(before, 0);
    scene.send(
        1,
        play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot: 1 }),
    );
    assert_eq!(scene.ticker(), 0);
    scene.ticks(2);
    assert_eq!(scene.ticker(), 2);
}

/// `Player.damageStatsAndHearts`: the attacker's `damage_dealt` statistic reaches its
/// scoreboard objective.
#[test]
fn damage_dealt_reaches_its_objective() {
    let mut scene = Scene::new(2.5);
    scene.console("scoreboard objectives add dealt minecraft.custom:minecraft.damage_dealt");
    scene.hold(1, stack("minecraft:iron_sword"));
    scene.charge(20);
    let bravo = scene.id(2);
    scene.attack(bravo);
    let score = scene
        .state
        .scoreboard
        .board
        .score("dealt", "Alpha")
        .map_or(0, |score| score.value);
    assert!(score > 0, "the dealt damage is mirrored, got {score}");
    // `ItemStack.hurtEnemy` counts the weapon's use.
    let used = scene.state.players[&1]
        .stats()
        .get(&plank_game::stat::StatKey::new(
            plank_game::stat::StatKind::Used,
            "minecraft:iron_sword",
        ));
    assert_eq!(used, 1, "the weapon's use");
}

/// A scene where Alpha stands in water, facing east, ready to release a Riptide I trident
/// held in `slot`.
fn riptide_scene(slot: &str) -> Scene {
    let mut scene = Scene::new(30.5);
    scene.console("setblock 0 -60 0 minecraft:water");
    scene.console(&format!(
        "item replace entity Alpha {slot} with \
         minecraft:trident[minecraft:enchantments={{\"minecraft:riptide\":1}}]"
    ));
    scene.charge(30);
    scene
}

/// Uses the trident for twelve ticks, releases it and runs the release's tick.
fn riptide(scene: &mut Scene, hand: play::InteractionHand) {
    scene.send(
        1,
        play::Serverbound::UseItem(play::UseItem {
            hand,
            sequence: VarInt(1),
            yaw: -90.0,
            pitch: 0.0,
        }),
    );
    scene.ticks(12);
    scene.send(
        1,
        play::Serverbound::PlayerAction(play::PlayerAction {
            action: play::PlayerActionKind::ReleaseUseItem,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: VarInt(2),
        }),
    );
    assert_eq!(
        scene.state.players[&1].living().spin_attack_ticks,
        20,
        "the spin started"
    );
    scene.ticks(1);
}

fn summon_husk(scene: &mut Scene, x: f64) -> i32 {
    summon_husk_at(scene, x, -60.0)
}

fn summon_husk_at(scene: &mut Scene, x: f64, y: f64) -> i32 {
    scene.console(&format!(
        "summon minecraft:husk {x} {y} 0.5 {{NoAI:1b,NoGravity:1b,Silent:1b}}"
    ));
    let husk = i32::from(entity_type_id("minecraft:husk").unwrap());
    scene
        .state
        .block_changes
        .context
        .entities
        .iter()
        .find(|entity| entity.base.type_id == husk)
        .unwrap()
        .base
        .id
}

/// `LivingEntity.checkAutoSpinAttack` with `Player.attack`: the spin hits a mob for 8 (less
/// the husk's armour), ends, turns the motion back and wears the trident.
#[test]
fn a_riptide_spin_attacks_a_mob() {
    for (slot, hand) in [
        ("weapon.mainhand", play::InteractionHand::MainHand),
        ("weapon.offhand", play::InteractionHand::OffHand),
    ] {
        let mut scene = riptide_scene(slot);
        if hand == play::InteractionHand::OffHand {
            scene.hold(1, stack("minecraft:iron_sword"));
            scene.charge(30);
        }
        let husk = summon_husk(&mut scene, 2.0);
        riptide(&mut scene, hand);
        let health = scene.state.mob_health(husk).unwrap();
        assert!(health > 12.0 && health < 12.3, "{slot}: {health}");
        let player = &scene.state.players[&1];
        assert_eq!(player.living().spin_attack_ticks, 0, "{slot}");
        assert!(!player.is_auto_spin_attack(), "{slot}");
        assert!(player.vitals().body.motion.x < 0.0, "{slot}");
        let trident = if hand == play::InteractionHand::OffHand {
            assert_eq!(player.main_hand_stack().damage(), 0, "the sword is unused");
            player.off_hand_stack()
        } else {
            player.main_hand_stack()
        };
        // One point for the release, one for the hit.
        assert_eq!(trident.damage(), 2, "{slot}");
    }
}

/// Out of the travel's box a mob is not touched and the spin goes on; a wall ends it.
#[test]
fn a_riptide_spin_misses_a_far_mob_and_stops_on_a_wall() {
    let mut scene = riptide_scene("weapon.mainhand");
    let husk = summon_husk(&mut scene, 9.0);
    riptide(&mut scene, play::InteractionHand::MainHand);
    assert_eq!(scene.state.mob_health(husk), Some(20.0));
    assert_eq!(scene.state.players[&1].living().spin_attack_ticks, 19);

    let mut scene = riptide_scene("weapon.mainhand");
    scene.console("fill 1 -60 0 1 -59 0 minecraft:stone");
    riptide(&mut scene, play::InteractionHand::MainHand);
    let player = &scene.state.players[&1];
    assert_eq!(player.living().spin_attack_ticks, 0);
    assert!(!player.is_auto_spin_attack());
}

/// The same attack on a player.
#[test]
fn a_riptide_spin_attacks_a_player() {
    let mut scene = riptide_scene("weapon.mainhand");
    scene.console("tp Bravo 2.0 -60 0.5");
    riptide(&mut scene, play::InteractionHand::MainHand);
    let health = scene.state.players[&2].living().health;
    assert!(health > 11.9 && health < 12.1, "{health}");
    assert_eq!(scene.state.players[&1].living().spin_attack_ticks, 0);
}

/// A husk ahead of Alpha at its own height (a release on the ground lifts the player).
fn husk_ahead(scene: &mut Scene) -> i32 {
    let y = scene.state.players[&1].pos().y;
    summon_husk_at(scene, 3.5, y)
}

/// Switches Alpha to a `spear` in the second hotbar slot.
fn switch_to_spear(scene: &mut Scene, spear: &str) {
    scene.console(&format!(
        "item replace entity Alpha hotbar.1 with minecraft:{spear}"
    ));
    scene.send(
        1,
        play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot: 1 }),
    );
}

fn on_fire(scene: &Scene, id: i32) -> bool {
    let entities = &scene.state.block_changes.context.entities;
    entities.get(id).unwrap().base.remaining_fire_ticks > 0
}

/// `PiercingWeapon.attack` and `Player.stabAttack` during a Riptide spin: the spear jabs for
/// the `attack_damage` attribute and runs its own post-attack effects; the damage
/// enchantments are those of `getWeaponItem`, the trident.
#[test]
fn a_jab_during_a_riptide_spin_uses_the_spear() {
    for spinning in [false, true] {
        let mut scene = riptide_scene("weapon.mainhand");
        if spinning {
            riptide(&mut scene, play::InteractionHand::MainHand);
        }
        switch_to_spear(
            &mut scene,
            "wooden_spear[minecraft:enchantments=\
             {\"minecraft:fire_aspect\":1,\"minecraft:sharpness\":5}]",
        );
        scene.ticks(14);
        let husk = husk_ahead(&mut scene);
        assert_eq!(scene.state.players[&1].is_auto_spin_attack(), spinning);
        scene.send(
            1,
            play::Serverbound::PlayerAction(play::PlayerAction {
                action: play::PlayerActionKind::Stab,
                pos: BlockPos::new(0, 0, 0),
                face: 0,
                sequence: VarInt(3),
            }),
        );
        let health = scene.state.mob_health(husk).unwrap();
        // 1 damage, and 3 more from the spear's Sharpness without the spin.
        let expected = if spinning { 19.06 } else { 16.064 };
        assert!((health - expected).abs() < 0.01, "{spinning}: {health}");
        assert!(on_fire(&scene, husk), "{spinning}");
        assert_eq!(scene.state.players[&1].main_hand_stack().damage(), 1);
    }
}

/// Uses the item in `hand` and runs a due kinetic charge, riding east at 16 blocks a second,
/// into a husk; the husk.
fn charge_into_a_husk(scene: &mut Scene, hand: play::InteractionHand) -> i32 {
    scene.send(
        1,
        play::Serverbound::UseItem(play::UseItem {
            hand,
            sequence: VarInt(4),
            yaw: -90.0,
            pitch: 0.0,
        }),
    );
    let husk = husk_ahead(scene);
    let player = scene.state.players.get_mut(&1).unwrap();
    assert!(player.living().use_state.is_using(), "the spear is in use");
    player.vitals_mut().known_movement = Vec3::new(0.8, 0.0, 0.0);
    player.living_mut().weapons.kinetic_due = Some(20);
    scene.state.kinetic_charge(1);
    husk
}

/// A charge started during a spin stabs with the spear, its Fire Aspect included, and the
/// use leaves the spin running (`startUsingItem` sets the using and hand bits only).
#[test]
fn a_kinetic_charge_during_a_riptide_spin_uses_the_spear() {
    let spear = "wooden_spear[minecraft:enchantments={\"minecraft:fire_aspect\":1}]";
    for (hand, spinning) in [
        (play::InteractionHand::MainHand, false),
        (play::InteractionHand::MainHand, true),
        (play::InteractionHand::OffHand, true),
    ] {
        let mut scene = riptide_scene("weapon.mainhand");
        if spinning {
            riptide(&mut scene, play::InteractionHand::MainHand);
        }
        if hand == play::InteractionHand::OffHand {
            scene.console(&format!(
                "item replace entity Alpha weapon.offhand with minecraft:{spear}"
            ));
        } else {
            switch_to_spear(&mut scene, spear);
        }
        scene.ticks(1);
        let husk = charge_into_a_husk(&mut scene, hand);
        let case = format!("{hand:?} {spinning}");
        assert_eq!(
            scene.state.players[&1].is_auto_spin_attack(),
            spinning,
            "{case}"
        );
        assert!(scene.state.mob_health(husk).unwrap() < 20.0, "{case}");
        assert!(on_fire(&scene, husk), "{case}");
    }
}

/// `ServerPlayer.getEnchantedDamage` reads `getWeaponItem`, the main hand: a charge from the
/// off hand takes the main hand's damage enchantments.
#[test]
fn an_off_hand_charge_reads_the_main_hands_damage_enchantments() {
    let health = |main_hand: &str| {
        let mut scene = riptide_scene("weapon.mainhand");
        scene.hold(1, stack("minecraft:stick"));
        scene.console(&format!(
            "item replace entity Alpha weapon.mainhand with minecraft:{main_hand}"
        ));
        scene.console("item replace entity Alpha weapon.offhand with minecraft:wooden_spear");
        scene.ticks(1);
        let husk = charge_into_a_husk(&mut scene, play::InteractionHand::OffHand);
        scene.state.mob_health(husk).unwrap()
    };
    let plain = health("stick");
    let sharp = health("stick[minecraft:enchantments={\"minecraft:sharpness\":5}]");
    assert!(plain < 20.0, "{plain}");
    assert!(plain - sharp > 2.5, "{plain} {sharp}");
}

/// The id of the entity `command` summons.
fn summoned(scene: &mut Scene, command: &str) -> i32 {
    scene.console(command);
    scene
        .state
        .block_changes
        .context
        .entities
        .iter()
        .map(Entity::id)
        .max()
        .unwrap()
}

fn interaction_of(scene: &Scene, id: i32) -> plank_game::entity::interaction::Interaction {
    let entity = scene.state.block_changes.context.entities.get(id).unwrap();
    let EntityKind::Interaction(interaction) = &entity.kind else {
        panic!("an interaction");
    };
    interaction.clone()
}

/// The sounds in `recorder`.
fn sounds_heard(recorder: &Recorder) -> Vec<play::SoundEventRef> {
    decoded::<play::Sound>(recorder)
        .into_iter()
        .map(|sound| sound.sound)
        .collect()
}

fn sound_named(name: &str) -> play::SoundEventRef {
    play::SoundEventRef::registry(sound_id(name).unwrap()).unwrap()
}

/// A click on an interaction is recorded with the player and the game time. Without a
/// response nothing else happens; with one the attack goes on against a target that takes
/// no harm: the cooldown restarts and everyone hears the harmless hit.
#[test]
fn an_interaction_records_clicks_and_answers_by_its_response() {
    let mut scene = Scene::new(8.5);
    let id = summoned(&mut scene, "summon minecraft:interaction 2.5 -60 0.5");
    let alpha = GameProfile::offline("Alpha").id.as_u128();
    scene.charge(30);
    scene.clear();
    let charged = scene.ticker();
    scene.attack(id);
    assert_eq!(scene.ticker(), charged);
    assert!(sounds_heard(&scene.alpha).is_empty());
    let attack = interaction_of(&scene, id).attack.expect("the attack");
    assert_eq!(attack.player, alpha);
    assert_eq!(attack.timestamp, scene.state.game_time());
    assert_eq!(interaction_of(&scene, id).interaction, None);

    scene.interact(1, id, false);
    let used = interaction_of(&scene, id).interaction.expect("the use");
    assert_eq!(used.player, alpha);
    assert!(decoded::<SwingAnimation>(&scene.alpha).is_empty());
    assert!(decoded::<SwingAnimation>(&scene.bravo).is_empty());

    scene.console("data merge entity @e[type=interaction,limit=1] {response:1b}");
    scene.charge(30);
    scene.clear();
    scene.attack(id);
    assert_eq!(scene.ticker(), 0);
    let harmless = sound_named("minecraft:entity.player.attack.nodamage");
    assert_eq!(sounds_heard(&scene.alpha), std::slice::from_ref(&harmless));
    assert_eq!(sounds_heard(&scene.bravo), [harmless]);
}

/// A display takes no click a client can make: an attack sent for it only makes the
/// harmless hit, and a spectator cannot watch from it, as it can from an interaction.
#[test]
fn a_display_is_not_picked_and_an_attack_on_it_is_harmless() {
    let mut scene = Scene::new(8.5);
    let display = summoned(&mut scene, "summon minecraft:block_display 2.5 -60 0.5");
    let interaction = summoned(&mut scene, "summon minecraft:interaction 2.5 -60 1.5");
    scene.charge(30);
    scene.clear();
    scene.attack(display);
    assert!(!closed(&scene.alpha));
    assert_eq!(scene.ticker(), 0);
    assert_eq!(
        sounds_heard(&scene.bravo),
        [sound_named("minecraft:entity.player.attack.nodamage")]
    );

    scene.console("gamemode spectator Alpha");
    scene.ticks(1);
    scene.clear();
    for target in [display, interaction] {
        scene.send(
            1,
            play::Serverbound::SpectatorAction(play::SpectatorAction {
                target: OptionalVarInt(Some(target)),
            }),
        );
    }
    assert_eq!(
        decoded::<SetCamera>(&scene.alpha),
        [SetCamera {
            camera_id: VarInt(interaction)
        }]
    );
}

/// `Cushion.hurtServer` refuses a player who may not build, so `Player.attack` goes on: the
/// cooldown restarts and everyone hears the harmless hit.
#[test]
fn an_adventure_player_hitting_a_cushion_only_makes_the_harmless_hit() {
    let mut scene = Scene::new(8.5);
    scene.console("gamemode adventure Alpha");
    let id = summoned(&mut scene, "summon minecraft:cushion 2.5 -60 0.5");
    scene.charge(30);
    scene.clear();
    scene.attack(id);
    assert!(scene.state.block_changes.context.entities.get(id).is_some());
    assert_eq!(scene.ticker(), 0);
    let harmless = sound_named("minecraft:entity.player.attack.nodamage");
    assert_eq!(sounds_heard(&scene.alpha), std::slice::from_ref(&harmless));
    assert_eq!(sounds_heard(&scene.bravo), [harmless]);
}

/// `Wolf.mobInteract` equips a copy of one held armour: its components go with it.
#[test]
fn wolf_armor_keeps_the_components_of_the_held_stack() {
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::components::text::Text;

    let mut scene = Scene::new(8.5);
    let uuid = GameProfile::offline("Alpha").id.as_u128();
    let ints: Vec<String> = (0..4)
        .rev()
        .map(|word| {
            #[allow(clippy::cast_possible_truncation, reason = "one word of the uuid")]
            let word = (uuid >> (32 * word)) as u32;
            word.cast_signed().to_string()
        })
        .collect();
    let id = summoned(
        &mut scene,
        &format!(
            "summon minecraft:wolf 2.5 -60 0.5 {{NoAI:1b,NoGravity:1b,Owner:[I;{}]}}",
            ints.join(",")
        ),
    );
    let mut armor = stack("minecraft:wolf_armor");
    armor.set(
        ComponentType::CUSTOM_NAME,
        ComponentValue::Text(Arc::new(Text::literal("Plate"))),
    );
    scene.hold(1, armor.clone());
    scene.interact(1, id, false);
    let entity = scene.state.block_changes.context.entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("a wolf");
    };
    let body = mob.mob.equipment.get(EquipmentSlot::Body);
    assert_eq!(*body, armor);
    assert!(scene.state.players[&1].main_hand_stack().is_empty());
}

/// `ArmorStand.skipAttackInteraction`: inside the spawn protection only an operator hits a
/// stand, by hand and with a spin; outside everybody does.
#[test]
fn a_protected_armor_stand_takes_no_hit() {
    let mut scene = Scene::new(2.5);
    let at = |x: f64| Vec3::new(x, -60.0, 0.5);
    let inside = scene.add_static("minecraft:armor_stand", at(1.5), 0.5, 1.975);
    Arc::make_mut(&mut scene.state.settings).spawn_protection = 2;
    let hit = |scene: &mut Scene, connection: ConnectionId, stand: i32, spin: bool| {
        scene.ticks(30);
        scene.clear();
        if spin {
            scene
                .state
                .spin_attack_touch(connection, EntityRef::Stored(stand));
        } else {
            scene.send(
                connection,
                play::Serverbound::Attack(play::Attack {
                    entity_id: VarInt(stand),
                }),
            );
        }
        decoded::<EntityEvent>(&scene.bravo).contains(&EntityEvent::new(stand, 32))
    };
    assert!(
        hit(&mut scene, 1, inside, false),
        "no operator, no protection"
    );
    scene.console("op Bravo");
    for spin in [false, true] {
        assert!(!hit(&mut scene, 1, inside, spin), "spin: {spin}");
        assert_ne!(scene.ticker(), 0, "the attack was not spent");
        assert!(
            hit(&mut scene, 2, inside, spin),
            "the operator, spin: {spin}"
        );
    }
    scene.console("tp Alpha 6.5 -60 0.5 -90 0");
    scene.console("tp Bravo 9.5 -60 0.5");
    scene.ticks(40);
    let outside = scene.add_static("minecraft:armor_stand", at(8.5), 0.5, 1.975);
    for spin in [false, true] {
        assert!(hit(&mut scene, 1, outside, spin), "outside, spin: {spin}");
    }
}
