//! Items used by hand, through the packets a client sends (`use_item_on`, `use_item`), by a
//! joined player who is in the entity index. A helper world without the user in the index
//! does not show a use that trips over its own user.

use std::sync::Arc;
use std::time::Instant;

use plank_data::GameVersion;
use plank_game::entity::Entity;
use plank_game::entity::vehicle::VehicleKind;
use plank_game::stat::{StatKey, StatKind};
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_items::components::text::Text;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_ports::testing::MemoryStorage;
use plank_ports::{ConnectionId, SpawnPoint, WorldInfo};
use plank_protocol::packets::play::{self, InteractionHand, UseItem, UseItemOn};
use plank_protocol::types::{BlockHitResult, VarInt};
use plank_types::{BlockPos, Difficulty, GameMode, Vec3};

use super::super::{Inbound, ServerState};
use super::{Channel, Recorder, join, pump, state_full, test_ports};

mod adventure;
mod anchor;
mod boat_leash;
mod eggs;
mod food;
/// The table of the other items.
mod items;
mod more;
mod obstruction;
mod reach;
mod scaffolding;
mod sneak;

/// Where the user stands: on a stone floor whose top is at y = -59.
const FEET: Vec3 = Vec3::new(0.5, -59.0, 0.5);
/// The floor's block layer.
const FLOOR: i32 = -60;
/// A sculk sensor beside the floor, which hears what a use posts.
const SENSOR: BlockPos = BlockPos::new(4, -59, 2);

struct Scene {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    _recorder: Recorder,
    sequence: i32,
}

fn block(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

impl Scene {
    /// One player on a stone floor, holding `count` of `item` in the first hotbar slot.
    fn new(item: &str, count: i32, mode: GameMode) -> Self {
        plank_mojang::testing::install_registries().expect("official server jar");
        let world = WorldInfo::transient(
            "world",
            5,
            SpawnPoint {
                pos: BlockPos::new(0, -59, 0),
                yaw: 0.0,
                pitch: 0.0,
                ..Default::default()
            },
            Difficulty::Easy,
            false,
        );
        let (mut state, storage, channel) = state_full(2, |_| {}, world, |_| {}, test_ports());
        let recorder = join(&mut state, &storage, &channel, 1, "User");
        let mut scene = Self {
            state,
            storage,
            channel,
            _recorder: recorder,
            sequence: 0,
        };
        // The chunks around the spawn arrive with the first ticks.
        scene.loaded(1);
        for x in -4..=4 {
            for z in -2..=8 {
                scene.set(BlockPos::new(x, FLOOR, z), "minecraft:stone");
            }
        }
        scene.stand(1, FEET);
        let player = scene.state.players.get_mut(&1).unwrap();
        player.change_game_mode(mode);
        player
            .inventory_mut()
            .items
            .set_stack(0, stack(item, count));
        scene.ticks(2);
        scene
    }

    fn set(&mut self, pos: BlockPos, name: &str) {
        let state = block(name);
        assert!(
            self.state
                .level_blocks()
                .set_block_default(pos, state, UpdateFlags::ALL)
                || self.state.level_blocks().state(pos) == state,
            "{name} at {pos:?}"
        );
    }

    fn loaded(&mut self, connection: ConnectionId) {
        self.state.handle(
            Inbound::Packet {
                connection,
                packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
            },
            Instant::now(),
        );
        self.ticks(2);
    }

    /// Teleports a player and confirms it (the join sent teleport 1).
    fn stand(&mut self, connection: ConnectionId, pos: Vec3) {
        self.state
            .players
            .get_mut(&connection)
            .unwrap()
            .teleport_to_destination(pos, Vec3::ZERO, 0.0, 0.0, 0);
        self.state.handle(
            Inbound::Packet {
                connection,
                packet: play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
                    teleport_id: VarInt(2),
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                    yaw: 0.0,
                    pitch: 0.0,
                }),
            },
            Instant::now(),
        );
    }

    fn other_player(&mut self, pos: Vec3) {
        let _recorder = join(&mut self.state, &self.storage, &self.channel, 2, "Other");
        self.loaded(2);
        self.stand(2, pos);
        self.ticks(1);
    }

    fn ticks(&mut self, count: usize) {
        for _ in 0..count {
            self.state.tick(Instant::now());
            pump(&mut self.state, &self.storage, &self.channel);
        }
    }

    fn send(&mut self, packet: play::Serverbound) {
        self.state.handle(
            Inbound::Packet {
                connection: 1,
                packet,
            },
            Instant::now(),
        );
    }

    fn next_sequence(&mut self) -> VarInt {
        self.sequence += 1;
        VarInt(self.sequence)
    }

    /// A right click at the air (or at water, which the client's block ray passes through).
    fn use_item(&mut self, yaw: f32, pitch: f32) {
        let sequence = self.next_sequence();
        self.send(play::Serverbound::UseItem(UseItem {
            hand: InteractionHand::MainHand,
            sequence,
            yaw,
            pitch,
        }));
    }

    fn use_item_on(&mut self, pos: BlockPos, face: u8, cursor: [f32; 3]) {
        let sequence = self.next_sequence();
        self.send(play::Serverbound::UseItemOn(UseItemOn {
            hand: InteractionHand::MainHand,
            hit: BlockHitResult {
                pos,
                face,
                cursor,
                inside: false,
                world_border_hit: false,
            },
            sequence,
        }));
    }

    /// A right click on the floor: the client sends the click on the block, which passes,
    /// and then the use of the item.
    fn click_floor(&mut self, yaw: f32, pitch: f32) {
        let ahead = 1.62 / f64::from(pitch).to_radians().tan();
        let turn = f64::from(yaw).to_radians();
        let (x, z) = (FEET.x - turn.sin() * ahead, FEET.z + turn.cos() * ahead);
        #[allow(clippy::cast_possible_truncation, reason = "a few blocks")]
        let pos = BlockPos::new(x.floor() as i32, FLOOR, z.floor() as i32);
        self.use_item_on(pos, 1, [0.5, 1.0, 0.5]);
        self.use_item(yaw, pitch);
    }

    fn hold_stack(&mut self, slot: usize, stack: ItemStack) {
        self.state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_stack(slot, stack);
    }

    fn count(&self) -> i32 {
        self.state.players[&1]
            .inventory()
            .items
            .stack(0)
            .map_or(0, |stack| stack.count())
    }

    fn used(&mut self, item: &str) -> i32 {
        self.state.flush_awards();
        self.state.players[&1]
            .stats()
            .get(&StatKey::new(StatKind::Used, item))
    }

    fn entities(&self, name: &str) -> Vec<&Entity> {
        let type_id = i32::from(plank_data::entities::entity_type_id(name).unwrap());
        self.state
            .block_changes
            .context
            .entities
            .iter()
            .filter(|entity| entity.base.type_id == type_id)
            .collect()
    }

    fn sensor_heard(&mut self) -> bool {
        let dormant = block("minecraft:sculk_sensor");
        for _ in 0..12 {
            self.ticks(1);
            if self.state.level_blocks().state(SENSOR) != dormant {
                return true;
            }
        }
        false
    }

    fn spawn_boat(&mut self, pos: Vec3) {
        let kind = VehicleKind::of_name("minecraft:oak_boat").unwrap();
        kind.spawn(&mut self.state.level_blocks(), pos, 0.0)
            .expect("a boat");
    }
}

/// Runs `test` under both game versions.
fn in_both_versions(test: impl Fn(GameVersion)) {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || test(version));
    }
}

fn boat_items(version: GameVersion) -> Vec<&'static str> {
    let mut items = vec![
        "minecraft:oak_boat",
        "minecraft:bamboo_raft",
        "minecraft:oak_chest_boat",
    ];
    if version == GameVersion::V26_4 {
        items.push("minecraft:poplar_boat");
    }
    items
}

#[test]
fn a_boat_is_placed_on_the_ground_by_a_click() {
    in_both_versions(|version| {
        for item in boat_items(version) {
            for (mode, left) in [(GameMode::Survival, 1), (GameMode::Creative, 2)] {
                let mut scene = Scene::new(item, 2, mode);
                scene.set(SENSOR, "minecraft:sculk_sensor");
                scene.ticks(60);
                assert_eq!(
                    scene.state.level_blocks().state(SENSOR),
                    block("minecraft:sculk_sensor"),
                    "the sensor is quiet before the use"
                );
                scene.click_floor(-20.0, 35.0);
                let case = format!("{version} {item} {mode:?}");
                let boats = scene.entities(item);
                assert_eq!(boats.len(), 1, "{case}");
                let base = &boats[0].base;
                assert_eq!(base.yaw.to_bits(), (-20.0f32).to_bits(), "{case}");
                assert!((base.pos.y - -59.0).abs() < 1e-6, "{case} {:?}", base.pos);
                assert!(
                    base.pos.z > 2.0 && base.pos.x > 1.0,
                    "{case} {:?}",
                    base.pos
                );
                assert_eq!(scene.count(), left, "{case}");
                assert_eq!(scene.used(item), 1, "{case}");
                assert!(scene.sensor_heard(), "{case}: entity_place");
            }
        }
    });
}

#[test]
fn a_boat_is_placed_on_water_by_a_use_in_the_air() {
    in_both_versions(|version| {
        for item in boat_items(version) {
            let mut scene = Scene::new(item, 1, GameMode::Survival);
            for x in -3..=3 {
                for z in 1..=5 {
                    scene.set(BlockPos::new(x, FLOOR - 1, z), "minecraft:stone");
                    scene.set(BlockPos::new(x, FLOOR, z), "minecraft:water");
                }
            }
            scene.use_item(0.0, 35.0);
            let boats = scene.entities(item);
            assert_eq!(boats.len(), 1, "{version} {item}");
            let pos = boats[0].base.pos;
            assert!(
                (pos.y - (-60.0 + 8.0 / 9.0)).abs() < 0.01 && pos.z > 2.5,
                "{version} {item} {pos:?}"
            );
            assert_eq!(scene.count(), 0, "{version} {item}");
            assert_eq!(scene.used(item), 1, "{version} {item}");
        }
    });
}

/// The reach of the use is 4.5 blocks, 5 in creative mode.
#[test]
fn a_boat_is_placed_up_to_the_reach() {
    in_both_versions(|version| {
        for (mode, pitch, placed) in [
            (GameMode::Survival, 21.4, 1),
            (GameMode::Survival, 20.8, 0),
            (GameMode::Creative, 19.1, 1),
            (GameMode::Creative, 18.7, 0),
        ] {
            let mut scene = Scene::new("minecraft:oak_boat", 1, mode);
            scene.use_item(0.0, pitch);
            assert_eq!(
                scene.entities("minecraft:oak_boat").len(),
                placed,
                "{version} {mode:?} {pitch}"
            );
        }
    });
}

/// An entity whose box holds the user's eyes takes the use; one further along the ray that
/// is out of the boat's way does not.
#[test]
fn a_boat_is_refused_when_another_entity_holds_the_eyes() {
    in_both_versions(|version| {
        let mut scene = Scene::new("minecraft:oak_boat", 1, GameMode::Survival);
        scene.other_player(FEET);
        scene.click_floor(0.0, 35.0);
        assert!(scene.entities("minecraft:oak_boat").is_empty(), "{version}");
        assert_eq!((scene.count(), scene.used("minecraft:oak_boat")), (1, 0));

        let mut scene = Scene::new("minecraft:oak_boat", 1, GameMode::Survival);
        scene.spawn_boat(Vec3::new(0.5, -57.6, 0.5));
        scene.click_floor(0.0, 35.0);
        assert_eq!(scene.entities("minecraft:oak_boat").len(), 1, "{version}");
        assert_eq!(scene.count(), 1, "{version}");

        let mut scene = Scene::new("minecraft:oak_boat", 1, GameMode::Survival);
        scene.other_player(Vec3::new(0.5, -59.0, 1.2));
        scene.click_floor(0.0, 35.0);
        assert_eq!(scene.entities("minecraft:oak_boat").len(), 1, "{version}");
        assert_eq!(scene.count(), 0, "{version}");
    });
}

/// `Level.noCollision` of the new boat: blocks, boats and pushable entities (the user too)
/// leave no room.
#[test]
fn a_boat_is_refused_without_room() {
    in_both_versions(|version| {
        let mut scene = Scene::new("minecraft:oak_boat", 1, GameMode::Survival);
        scene.set(BlockPos::new(1, -59, 2), "minecraft:stone");
        scene.click_floor(0.0, 35.0);
        assert!(
            scene.entities("minecraft:oak_boat").is_empty(),
            "{version}: block"
        );
        assert_eq!((scene.count(), scene.used("minecraft:oak_boat")), (1, 0));

        let mut scene = Scene::new("minecraft:oak_boat", 2, GameMode::Survival);
        scene.click_floor(0.0, 35.0);
        scene.click_floor(0.0, 35.0);
        assert_eq!(
            scene.entities("minecraft:oak_boat").len(),
            1,
            "{version}: boat"
        );
        assert_eq!(scene.count(), 1, "{version}: boat");

        let mut scene = Scene::new("minecraft:oak_boat", 1, GameMode::Survival);
        scene.other_player(Vec3::new(0.5, -59.0, 2.8));
        scene.click_floor(0.0, 35.0);
        assert!(
            scene.entities("minecraft:oak_boat").is_empty(),
            "{version}: player"
        );

        // Looking straight down, the boat would overlap the user.
        let mut scene = Scene::new("minecraft:oak_boat", 1, GameMode::Survival);
        scene.use_item(0.0, 90.0);
        assert!(
            scene.entities("minecraft:oak_boat").is_empty(),
            "{version}: user"
        );
    });
}

/// Every boat and raft item of the version.
#[test]
fn every_boat_item_places_its_boat() {
    in_both_versions(|version| {
        let mut woods = vec![
            "acacia", "birch", "cherry", "dark_oak", "jungle", "mangrove", "oak", "pale_oak",
            "spruce",
        ];
        if version == GameVersion::V26_4 {
            woods.push("poplar");
        }
        let items = woods
            .iter()
            .flat_map(|wood| {
                [
                    format!("minecraft:{wood}_boat"),
                    format!("minecraft:{wood}_chest_boat"),
                ]
            })
            .chain(["minecraft:bamboo_raft", "minecraft:bamboo_chest_raft"].map(str::to_owned));
        for item in items {
            let mut scene = Scene::new(&item, 1, GameMode::Survival);
            scene.use_item(0.0, 35.0);
            assert_eq!(scene.entities(&item).len(), 1, "{version} {item}");
            assert_eq!(scene.used(&item), 1, "{version} {item}");
        }
    });
}

/// `createDefaultStackConfig`: the placed boat takes the item's custom name.
#[test]
fn a_named_boat_item_places_a_named_boat() {
    in_both_versions(|version| {
        let mut scene = Scene::new("minecraft:oak_boat", 1, GameMode::Survival);
        let mut named = stack("minecraft:oak_boat", 1);
        named.set(
            ComponentType::CUSTOM_NAME,
            ComponentValue::Text(Arc::new(Text::literal("Bo"))),
        );
        scene.hold_stack(0, named);
        scene.use_item(0.0, 35.0);
        let boats = scene.entities("minecraft:oak_boat");
        assert_eq!(boats.len(), 1, "{version}");
        assert!(boats[0].base.custom_name.is_some(), "{version}");
    });
}
