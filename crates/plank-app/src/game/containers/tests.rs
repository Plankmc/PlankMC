//! Containers through the game loop: the packet sequences of spike S4, quick moves, double
//! chests, ender chests, shulker boxes, refused loot containers and the saved contents; the
//! live block-entity store and the M9 opener timings (spikes S9, S10).
//!
//! The lid events and the rechecks run in the block-event and scheduled-tick phases (M9 D7).

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_game::block_entity::LiveState;
use plank_game::container::block_entity::{ContainerContents, ITEMS, LOCK, LOOT_TABLE};
use plank_game::menu::Storage;
use plank_game::recipe::manager;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_items::{ItemId, ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{ChunkKey, ConnectionId, JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::inventory::ClickType;
use plank_protocol::packets::play::{
    self, AddEntity, BlockEvent, ContainerClick, ContainerClose, ContainerSetContent,
    ContainerSetSlot, OpenScreen, PlaceGhostRecipe, PlaceRecipe, RecipeBookAdd,
    ServerboundContainerClose, SetActionBarText, Sound, SoundEventRef,
};
use plank_protocol::types::{HashedStack, VarInt};
use plank_types::{BlockPos, Difficulty, GameProfile, TextComponent};
use plank_world::LocalPos;

use crate::game::inventory::encode_stack;
use crate::game::tests::{Channel, Recorder, pump, state_with};
use crate::game::{Inbound, ServerState};

mod mount_screen;
mod result_take;
mod window_resend;

const ALEX: ConnectionId = 1;
const BOB: ConnectionId = 2;

fn world() -> WorldInfo {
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

fn state_of(name: &str, props: &[(&str, &str)]) -> u16 {
    plank_data::blocks::block(name)
        .unwrap()
        .state_with(props)
        .unwrap()
}

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

fn sound_id(name: &str) -> i32 {
    let id = plank_data::registry::static_registry("minecraft:sound_event")
        .and_then(|r| r.id_of(name))
        .unwrap();
    i32::try_from(id).unwrap()
}

fn items_list(entries: &[(i8, &str, i32)]) -> Tag {
    Tag::List(
        entries
            .iter()
            .map(|&(slot, id, count)| {
                Tag::Compound(
                    Compound::new()
                        .with("Slot", Tag::Byte(slot))
                        .with("id", id)
                        .with("count", count),
                )
            })
            .collect(),
    )
}

struct Game {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    clients: Vec<(ConnectionId, Recorder)>,
    /// A block next to Alex's feet.
    base: BlockPos,
}

impl Game {
    fn new() -> Self {
        let (state, storage, channel) = state_with(2, |_| {}, world());
        let mut game = Self {
            state,
            storage,
            channel,
            clients: Vec::new(),
            base: BlockPos::new(0, 0, 0),
        };
        game.join(ALEX, "Alex");
        let feet = game.state.players[&ALEX].pos();
        #[allow(clippy::cast_possible_truncation)]
        let base = BlockPos::new(
            feet.x.floor() as i32 + 1,
            feet.y.floor() as i32,
            feet.z.floor() as i32,
        );
        game.base = base;
        game
    }

    fn join(&mut self, connection: ConnectionId, name: &str) {
        let recorder = Recorder::default();
        self.state.handle(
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
        self.clients.push((connection, recorder));
        self.ticks(2);
        assert!(self.state.players.contains_key(&connection));
        self.take(connection);
    }

    fn ticks(&mut self, n: usize) {
        for _ in 0..n {
            pump(&mut self.state, &self.storage, &self.channel);
            self.state.tick(Instant::now());
        }
        pump(&mut self.state, &self.storage, &self.channel);
    }

    fn packet(&mut self, connection: ConnectionId, packet: play::Serverbound) {
        self.state
            .handle(Inbound::Packet { connection, packet }, Instant::now());
    }

    /// The packets sent to `connection` since the last call, with their ids.
    fn take(&self, connection: ConnectionId) -> Vec<(i32, Bytes)> {
        let recorder = &self
            .clients
            .iter()
            .find(|(id, _)| *id == connection)
            .unwrap()
            .1;
        let mut sent = recorder.0.lock().unwrap();
        sent.drain(..)
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = &bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    Some((id, Bytes::copy_from_slice(body)))
                }
                _ => None,
            })
            .collect()
    }

    fn take_all(&self) {
        for (id, _) in &self.clients {
            self.take(*id);
        }
    }

    /// Places a block (with its block entity) and forgets the packets it caused.
    fn place(&mut self, pos: BlockPos, state: u16) {
        assert!(
            self.state
                .level_blocks()
                .set_block_default(pos, state, UpdateFlags::ALL)
        );
        self.ticks(1);
        self.take_all();
    }

    fn nbt(&self, pos: BlockPos) -> Compound {
        self.state
            .world
            .chunks
            .get(pos.chunk())
            .unwrap()
            .block_entities()
            .get(LocalPos::from_block(pos.x, pos.y, pos.z))
            .unwrap()
            .nbt
            .clone()
    }

    fn edit_nbt(&mut self, pos: BlockPos, edit: impl FnOnce(&mut Compound)) {
        let mut world = self.state.level_blocks();
        edit(&mut world.block_entity_mut(pos).unwrap().nbt);
    }

    fn use_block(&mut self, connection: ConnectionId, pos: BlockPos) -> bool {
        super::use_block(&mut self.state, connection, pos)
    }

    fn open_id(&self, connection: ConnectionId) -> Option<i32> {
        self.state.players[&connection]
            .inventory()
            .menus
            .open_menu()
            .map(plank_game::menu::Menu::container_id)
    }

    fn state_id(&self, connection: ConnectionId) -> i32 {
        self.state.players[&connection]
            .inventory()
            .menus
            .open_menu()
            .unwrap()
            .core
            .state_id()
    }

    fn shift_click(&mut self, connection: ConnectionId, slot: i16) {
        self.click(connection, slot, 0, ClickType::QuickMove);
    }

    fn click(&mut self, connection: ConnectionId, slot: i16, button: i8, input: ClickType) {
        let packet = ContainerClick {
            container_id: VarInt(self.open_id(connection).unwrap()),
            state_id: VarInt(self.state_id(connection)),
            slot,
            button,
            input,
            changed_slots: Vec::new(),
            carried: HashedStack::EMPTY,
        };
        self.packet(connection, play::Serverbound::ContainerClick(packet));
    }

    fn close(&mut self, connection: ConnectionId) {
        let container_id = VarInt(self.open_id(connection).unwrap_or(0));
        self.packet(
            connection,
            play::Serverbound::ContainerClose(ServerboundContainerClose { container_id }),
        );
    }

    fn set_item(&mut self, connection: ConnectionId, slot: usize, stack: ItemStack) {
        self.state
            .players
            .get_mut(&connection)
            .unwrap()
            .inventory_mut()
            .items
            .set_stack(slot, stack);
    }
}

fn ids(packets: &[(i32, Bytes)]) -> Vec<i32> {
    packets.iter().map(|(id, _)| *id).collect()
}

fn decode<T: Decode>(packets: &[(i32, Bytes)], id: i32) -> Vec<T> {
    packets
        .iter()
        .filter(|(i, _)| *i == id)
        .map(|(_, body)| {
            let mut bytes: &[u8] = body;
            T::decode(&mut bytes).unwrap()
        })
        .collect()
}

fn sound_of(packet: &Sound) -> i32 {
    match packet.sound {
        SoundEventRef::Registry(id) => id,
        SoundEventRef::Direct { .. } => -1,
    }
}

fn sounds(packets: &[(i32, Bytes)]) -> Vec<i32> {
    decode::<Sound>(packets, cb::SOUND)
        .iter()
        .map(sound_of)
        .collect()
}

fn lid_counts(packets: &[(i32, Bytes)]) -> Vec<u8> {
    decode::<BlockEvent>(packets, cb::BLOCK_EVENT)
        .iter()
        .map(|event| event.b1)
        .collect()
}

#[test]
fn opening_a_chest_follows_paper_order_and_the_lid_event_repeats() {
    let mut game = Game::new();
    let chest = state_of("minecraft:chest", &[]);
    let pos = game.base;
    game.place(pos, chest);
    assert!(game.use_block(ALEX, pos));
    let sent = game.take(ALEX);
    assert_eq!(
        ids(&sent),
        [
            cb::SOUND,
            cb::OPEN_SCREEN,
            cb::CONTAINER_SET_CONTENT,
            cb::CONTAINER_SET_SLOT
        ]
    );
    let sound = &decode::<Sound>(&sent, cb::SOUND)[0];
    assert_eq!(sound_of(sound), sound_id("minecraft:block.chest.open"));
    assert!((sound.volume - 0.5).abs() < f32::EPSILON);
    let screen = &decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0];
    assert_eq!(screen.container_id, VarInt(1));
    assert_eq!(screen.menu_type, VarInt(2));
    assert_eq!(
        screen.title,
        TextComponent::translatable("container.chest", Vec::new())
    );
    let content = &decode::<ContainerSetContent>(&sent, cb::CONTAINER_SET_CONTENT)[0];
    assert_eq!(
        (content.container_id, content.state_id),
        (VarInt(1), VarInt(1))
    );
    assert_eq!(content.items.len(), 63);
    let off_hand = &decode::<ContainerSetSlot>(&sent, cb::CONTAINER_SET_SLOT)[0];
    assert_eq!((off_hand.container_id, off_hand.slot), (VarInt(0), 45));

    // The lid event goes out at the next block-event phase, then again with every recheck
    // (5 ticks), even though the count did not change (spikes S9, S10).
    game.ticks(1);
    let events = decode::<BlockEvent>(&game.take(ALEX), cb::BLOCK_EVENT);
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].pos, events[0].b0, events[0].b1), (pos, 1, 1));
    assert_eq!(
        events[0].block,
        VarInt(i32::try_from(plank_game::world::block_id(chest)).unwrap())
    );
    game.ticks(5);
    let events = decode::<BlockEvent>(&game.take(ALEX), cb::BLOCK_EVENT);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].b1, 1);

    // Closing at G+6 (Paper's delayed close): nothing in the handler; the recheck at G+10
    // plays the close sound and sends `1 0`; no container_close.
    game.close(ALEX);
    assert!(game.take(ALEX).is_empty());
    assert_eq!(game.open_id(ALEX), None);
    game.ticks(3);
    let sent = game.take(ALEX);
    assert!(decode::<Sound>(&sent, cb::SOUND).is_empty());
    assert!(decode::<BlockEvent>(&sent, cb::BLOCK_EVENT).is_empty());
    game.ticks(1);
    let sent = game.take(ALEX);
    assert!(!ids(&sent).contains(&cb::CONTAINER_CLOSE));
    assert_eq!(sounds(&sent), [sound_id("minecraft:block.chest.close")]);
    let events = decode::<BlockEvent>(&sent, cb::BLOCK_EVENT);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].b1, 0);
}

#[test]
fn bundle_selection_packet_stays_in_the_open_chest() {
    use plank_items::components::container::BundleContents;
    use plank_items::{ComponentType, ComponentValue, ItemStackTemplate};

    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    let templates: Vec<ItemStackTemplate> =
        [stack("minecraft:dirt", 10), stack("minecraft:stone", 5)]
            .iter()
            .filter_map(ItemStackTemplate::from_stack)
            .collect();
    let mut bundle = stack("minecraft:bundle", 1);
    bundle.set(
        ComponentType::BUNDLE_CONTENTS,
        ComponentValue::BundleContents(Arc::new(BundleContents::new(templates))),
    );
    {
        let mut world = game.state.level_blocks();
        plank_game::block_entity::with_live(&mut world, pos, |_, live| {
            live.contents_mut()
                .unwrap()
                .set(0, ItemSlot::from_stack(bundle));
        });
    }
    assert!(game.use_block(ALEX, pos));
    game.take(ALEX);
    // The client scrolls to the second entry: the server answers nothing.
    game.packet(
        ALEX,
        play::Serverbound::BundleItemSelected(play::BundleItemSelected {
            slot_id: VarInt(0),
            selected_item_index: VarInt(1),
        }),
    );
    assert!(game.take(ALEX).is_empty());
    // The stored bundle keeps the selection.
    let mut world = game.state.level_blocks();
    let selected = plank_game::block_entity::with_live(&mut world, pos, |_, live| {
        let ItemSlot::Stack(bundle) = live.contents().unwrap().get(0) else {
            panic!("the bundle stays");
        };
        let Some(ComponentValue::BundleContents(contents)) =
            bundle.get(ComponentType::BUNDLE_CONTENTS)
        else {
            panic!("the contents stay");
        };
        contents.selected()
    });
    assert_eq!(selected, Some(1));
}

#[test]
fn opening_while_open_sends_no_close_and_the_old_chest_closes_at_its_recheck() {
    let mut game = Game::new();
    let chest = game.base;
    let barrel = BlockPos::new(chest.x, chest.y, chest.z + 1);
    game.place(chest, state_of("minecraft:chest", &[]));
    game.place(barrel, state_of("minecraft:barrel", &[("facing", "up")]));
    assert!(game.use_block(ALEX, chest));
    game.ticks(1);
    game.take(ALEX);
    assert!(game.use_block(ALEX, barrel));
    let sent = game.take(ALEX);
    assert!(!ids(&sent).contains(&cb::CONTAINER_CLOSE));
    let screen = &decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0];
    assert_eq!(screen.container_id, VarInt(2));
    assert_eq!(
        sound_of(&decode::<Sound>(&sent, cb::SOUND)[0]),
        sound_id("minecraft:block.barrel.open")
    );
    // The barrel is open in the world.
    let open = game.state.level_blocks().state(barrel);
    assert_eq!(plank_data::blocks::property_of(open, "open"), Some("true"));
    // Within five ticks the chest notices and closes for everyone.
    game.ticks(6);
    let sent = game.take(ALEX);
    let sounds: Vec<i32> = decode::<Sound>(&sent, cb::SOUND)
        .iter()
        .map(sound_of)
        .collect();
    assert_eq!(sounds, [sound_id("minecraft:block.chest.close")]);
    let events = decode::<BlockEvent>(&sent, cb::BLOCK_EVENT);
    assert!(events.iter().any(|e| e.pos == chest && e.b1 == 0));
    assert_eq!(game.open_id(ALEX), Some(2));
    // Closing the barrel (at G+7) resets its state at its next recheck (G+11).
    game.close(ALEX);
    game.ticks(3);
    let open = game.state.level_blocks().state(barrel);
    assert_eq!(plank_data::blocks::property_of(open, "open"), Some("true"));
    game.ticks(1);
    let closed = game.state.level_blocks().state(barrel);
    assert_eq!(
        plank_data::blocks::property_of(closed, "open"),
        Some("false")
    );
}

#[test]
fn quick_move_between_chest_and_inventory_is_written_to_the_block_entity() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    game.edit_nbt(pos, |nbt| {
        nbt.insert(ITEMS, items_list(&[(0, "minecraft:dirt", 10)]));
    });
    assert!(game.use_block(ALEX, pos));
    let sent = game.take(ALEX);
    let content = &decode::<ContainerSetContent>(&sent, cb::CONTAINER_SET_CONTENT)[0];
    assert_eq!(content.items[0], encode_stack(&stack("minecraft:dirt", 10)));
    game.state
        .world
        .chunks
        .get_mut(pos.chunk())
        .unwrap()
        .mark_saved();

    // Chest slot 0 goes to the rightmost hotbar slot.
    game.shift_click(ALEX, 0);
    let inventory = &game.state.players[&ALEX].inventory().items;
    assert_eq!(inventory.stack(8).unwrap(), stack("minecraft:dirt", 10));
    assert_eq!(game.nbt(pos).list(ITEMS), Some(&[][..]));
    assert!(
        game.state
            .world
            .chunks
            .get(pos.chunk())
            .unwrap()
            .is_unsaved()
    );

    // And back into the chest (menu slot 62 is hotbar slot 8).
    game.shift_click(ALEX, 62);
    let (contents, _) = ContainerContents::decode(&game.nbt(pos), 27);
    assert_eq!(contents.get(0).stack(), Some(&stack("minecraft:dirt", 10)));
    assert!(
        game.state.players[&ALEX]
            .inventory()
            .items
            .stack(8)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn double_chest_shows_the_right_half_first() {
    let mut game = Game::new();
    // Facing north, a right half's partner is to the west.
    let right = BlockPos::new(game.base.x, game.base.y, game.base.z + 2);
    let left = BlockPos::new(right.x - 1, right.y, right.z);
    game.place(
        right,
        state_of("minecraft:chest", &[("facing", "north"), ("type", "right")]),
    );
    game.place(
        left,
        state_of("minecraft:chest", &[("facing", "north"), ("type", "left")]),
    );
    game.edit_nbt(right, |nbt| {
        nbt.insert(ITEMS, items_list(&[(0, "minecraft:dirt", 1)]));
    });
    game.edit_nbt(left, |nbt| {
        nbt.insert(ITEMS, items_list(&[(0, "minecraft:stone", 2)]));
    });
    assert!(game.use_block(ALEX, left));
    let sent = game.take(ALEX);
    // Only the right half plays the sound, between both halves.
    let sounds = decode::<Sound>(&sent, cb::SOUND);
    assert_eq!(sounds.len(), 1);
    assert_eq!(sounds[0].x, sound_coord(f64::from(right.x)));
    let screen = &decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0];
    assert_eq!(screen.menu_type, VarInt(5));
    assert_eq!(
        screen.title,
        TextComponent::translatable("container.chestDouble", Vec::new())
    );
    let content = &decode::<ContainerSetContent>(&sent, cb::CONTAINER_SET_CONTENT)[0];
    assert_eq!(content.items.len(), 90);
    assert_eq!(content.items[0], encode_stack(&stack("minecraft:dirt", 1)));
    assert_eq!(
        content.items[27],
        encode_stack(&stack("minecraft:stone", 2))
    );
    // Both lids move, the first half first.
    game.ticks(1);
    let events = decode::<BlockEvent>(&game.take(ALEX), cb::BLOCK_EVENT);
    let positions: Vec<BlockPos> = events.iter().map(|e| e.pos).collect();
    assert_eq!(positions, [right, left]);
    // A shift-click from the second half lands in the hotbar and is saved in the left chest.
    game.shift_click(ALEX, 27);
    assert!(game.nbt(left).list(ITEMS).unwrap().is_empty());
    assert_eq!(game.nbt(right).list(ITEMS).unwrap().len(), 1);
}

#[test]
fn ender_chest_shows_each_player_their_own_items() {
    let mut game = Game::new();
    game.join(BOB, "Bob");
    let pos = game.base;
    game.place(pos, state_of("minecraft:ender_chest", &[]));
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .ender
        .set(0, ItemSlot::from_stack(stack("minecraft:diamond", 3)));
    assert!(game.use_block(ALEX, pos));
    let alex = game.take(ALEX);
    let bob_hears = game.take(BOB);
    assert!(game.use_block(BOB, pos));
    let bob = game.take(BOB);
    let alex_content = &decode::<ContainerSetContent>(&alex, cb::CONTAINER_SET_CONTENT)[0];
    let bob_content = &decode::<ContainerSetContent>(&bob, cb::CONTAINER_SET_CONTENT)[0];
    assert_eq!(
        alex_content.items[0],
        encode_stack(&stack("minecraft:diamond", 3))
    );
    assert_eq!(bob_content.items[0], encode_stack(&ItemStack::EMPTY));
    assert_eq!(
        decode::<OpenScreen>(&bob, cb::OPEN_SCREEN)[0].title,
        TextComponent::translatable("container.enderchest", Vec::new())
    );
    // One open sound, heard by both; Bob's open plays none.
    assert_eq!(
        sound_of(&decode::<Sound>(&bob_hears, cb::SOUND)[0]),
        sound_id("minecraft:block.ender_chest.open")
    );
    assert!(decode::<Sound>(&bob, cb::SOUND).is_empty());
    // Lid events with 1, then 2 viewers.
    game.ticks(1);
    let events = decode::<BlockEvent>(&game.take(BOB), cb::BLOCK_EVENT);
    let counts: Vec<u8> = events.iter().map(|e| e.b1).collect();
    assert_eq!(counts, [1, 2]);
    // Alex's shift-click moves Alex's diamond only; the block entity holds no items.
    game.shift_click(ALEX, 0);
    assert!(
        game.state.players[&ALEX]
            .inventory()
            .ender
            .get(0)
            .is_empty()
    );
    assert_eq!(
        game.state.players[&ALEX].inventory().items.stack(8),
        Some(stack("minecraft:diamond", 3))
    );
    assert!(!game.nbt(pos).contains_key(ITEMS));
}

#[test]
fn shulker_box_keeps_its_contents_and_refuses_shulker_boxes() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:shulker_box", &[("facing", "up")]));
    game.set_item(ALEX, 0, stack("minecraft:stone", 5));
    game.set_item(ALEX, 1, stack("minecraft:blue_shulker_box", 1));
    assert!(game.use_block(ALEX, pos));
    let sent = game.take(ALEX);
    let shulker = plank_data::registry::static_registry("minecraft:menu")
        .unwrap()
        .id_of("minecraft:shulker_box")
        .unwrap();
    // 26.3's menu ids, from the 26.3 registry.
    assert_eq!(
        plank_data::registry::static_registry_for(plank_data::GameVersion::V26_3, "minecraft:menu")
            .unwrap()
            .id_of("minecraft:shulker_box"),
        Some(20)
    );
    assert_eq!(
        decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0].menu_type,
        VarInt(i32::try_from(shulker).unwrap())
    );
    assert_eq!(
        sound_of(&decode::<Sound>(&sent, cb::SOUND)[0]),
        sound_id("minecraft:block.shulker_box.open")
    );
    // Hotbar slots 0 and 1 are menu slots 54 and 55.
    game.shift_click(ALEX, 55);
    assert!(!game.nbt(pos).contains_key(ITEMS));
    game.shift_click(ALEX, 54);
    let (contents, _) = ContainerContents::decode(&game.nbt(pos), 27);
    assert_eq!(contents.get(0).stack(), Some(&stack("minecraft:stone", 5)));
    game.close(ALEX);
    game.ticks(1);
    let (contents, _) = ContainerContents::decode(&game.nbt(pos), 27);
    assert_eq!(contents.get(0).stack(), Some(&stack("minecraft:stone", 5)));
    // Reopened once the lid closed, emptied: the key goes away again.
    game.ticks(10);
    assert!(game.use_block(ALEX, pos));
    assert_eq!(game.open_id(ALEX), Some(2));
    game.shift_click(ALEX, 0);
    assert!(!game.nbt(pos).contains_key(ITEMS));
}

#[test]
fn loot_table_containers_are_rolled_when_a_player_opens_them() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    game.edit_nbt(pos, |nbt| {
        nbt.insert(LOOT_TABLE, "minecraft:chests/simple_dungeon");
        nbt.insert("LootTableSeed", Tag::Long(42));
    });
    assert!(game.use_block(ALEX, pos));
    assert!(game.open_id(ALEX).is_some());
    let nbt = game.nbt(pos);
    assert!(!nbt.contains_key(LOOT_TABLE));
    assert!(!nbt.contains_key("LootTableSeed"));
    // The dungeon table gives at least five stacks.
    assert!(nbt.list(ITEMS).is_some_and(|items| items.len() >= 5));
}

/// The roll reads the opening player's luck (`Player.getLuck`, the luck attribute), not 0: a
/// table with quality entries rolls differently with a luck effect than without one.
#[test]
fn loot_table_containers_roll_with_the_opening_players_luck() {
    use plank_game::loot::container::{Looter, fill};

    let mut game = Game::new();
    // The fishing table is the shipped table with quality entries; any table can be named.
    let table = "minecraft:gameplay/fishing";
    let seed = 42;
    let rolled = |luck: f32| {
        let mut world = plank_game::world::memory::MemoryWorld::new();
        let mut slots = vec![ItemSlot::Empty; 27];
        fill(
            &mut world,
            table,
            seed,
            BlockPos::new(0, 0, 0),
            Some(Looter { entity: 0, luck }),
            &mut slots,
        );
        slots
    };
    assert_ne!(rolled(0.0), rolled(1.0), "the table must depend on luck");
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    game.edit_nbt(pos, |nbt| {
        nbt.insert(LOOT_TABLE, table);
        nbt.insert("LootTableSeed", Tag::Long(seed));
    });
    let luck = plank_data::effects::mob_effect_id("minecraft:luck").unwrap();
    let instance = plank_game::living::effects::MobEffectInstance::new(u32::from(luck), 600, 0);
    game.state
        .with_living(ALEX, |state, ctx| {
            plank_game::living::effects::add_effect(state, ctx, instance)
        })
        .unwrap();
    assert_eq!(
        game.state.players[&ALEX]
            .living()
            .attributes
            .value("minecraft:luck"),
        1.0
    );
    assert!(game.use_block(ALEX, pos));
    assert!(game.open_id(ALEX).is_some());
    let (contents, _) = ContainerContents::decode(&game.nbt(pos), 27);
    assert_eq!(contents.slots().to_vec(), rolled(1.0));
}

#[test]
fn locked_container_shows_the_message_and_spends_a_window_id() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:barrel", &[]));
    game.edit_nbt(pos, |nbt| {
        nbt.insert(LOCK, Compound::new().with("items", "minecraft:stick"));
    });
    assert!(game.use_block(ALEX, pos));
    let sent = game.take(ALEX);
    // Paper's lock check event sends an action bar text, not a system chat overlay.
    assert_eq!(ids(&sent), [cb::SET_ACTION_BAR_TEXT, cb::SOUND]);
    let bar = &decode::<SetActionBarText>(&sent, cb::SET_ACTION_BAR_TEXT)[0];
    assert_eq!(
        bar.text,
        TextComponent::translatable(
            "container.isLocked",
            vec![TextComponent::translatable("container.barrel", Vec::new())]
        )
    );
    assert_eq!(
        sound_of(&decode::<Sound>(&sent, cb::SOUND)[0]),
        sound_id("minecraft:block.chest.locked")
    );
    let selected = usize::from(game.state.players[&ALEX].selected_slot());
    game.set_item(ALEX, selected, stack("minecraft:stick", 1));
    assert!(game.use_block(ALEX, pos));
    assert_eq!(game.open_id(ALEX), Some(2));
}

#[test]
fn removing_an_open_chest_closes_the_menu_after_the_block_update() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    game.edit_nbt(pos, |nbt| {
        nbt.insert(ITEMS, items_list(&[(0, "minecraft:dirt", 10)]));
    });
    assert!(game.use_block(ALEX, pos));
    game.ticks(1);
    game.take(ALEX);
    assert!(
        game.state
            .level_blocks()
            .set_block_default(pos, 0, UpdateFlags::ALL)
    );
    game.ticks(1);
    let sent = game.take(ALEX);
    // The menu keeps showing the removed block entity until it closes (vanilla's removed
    // object; Paper sends no slot update first).
    assert!(
        decode::<ContainerSetSlot>(&sent, cb::CONTAINER_SET_SLOT)
            .iter()
            .all(|slot| slot.container_id != VarInt(1))
    );
    let ids = ids(&sent);
    let update = ids.iter().position(|&id| id == cb::BLOCK_UPDATE).unwrap();
    let close = ids
        .iter()
        .position(|&id| id == cb::CONTAINER_CLOSE)
        .unwrap();
    assert!(update < close);
    assert_eq!(
        decode::<ContainerClose>(&sent, cb::CONTAINER_CLOSE)[0].container_id,
        VarInt(1)
    );
    // The block entity is gone: no close sound.
    assert!(decode::<Sound>(&sent, cb::SOUND).is_empty());
    assert_eq!(game.open_id(ALEX), None);
}

#[test]
fn container_contents_are_saved_with_the_chunk() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:barrel", &[]));
    game.set_item(ALEX, 4, stack("minecraft:oak_log", 7));
    assert!(game.use_block(ALEX, pos));
    // Hotbar slot 4 is menu slot 58.
    game.shift_click(ALEX, 58);
    game.state.shutdown();
    game.storage.complete_all();
    let saved = game
        .storage
        .chunk(ChunkKey::new(game.state.world.level, pos.chunk()))
        .expect("the chunk was saved");
    let entity = saved
        .block_entities()
        .get(LocalPos::from_block(pos.x, pos.y, pos.z))
        .expect("the barrel was saved");
    let (contents, locked) = ContainerContents::decode(&entity.nbt, 27);
    assert_eq!(locked, 0);
    assert_eq!(
        contents.get(0).stack(),
        Some(&stack("minecraft:oak_log", 7))
    );
}

#[test]
fn close_noticed_at_next_recheck() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    let open = sound_id("minecraft:block.chest.open");
    let close = sound_id("minecraft:block.chest.close");
    // Opened at G, closed at G+3: close sound and `1 0` at G+5.
    assert!(game.use_block(ALEX, pos));
    assert_eq!(sounds(&game.take(ALEX)), [open]);
    game.ticks(1);
    assert_eq!(lid_counts(&game.take(ALEX)), [1]);
    game.ticks(2);
    game.take(ALEX);
    game.close(ALEX);
    assert!(game.take(ALEX).is_empty());
    game.ticks(1);
    assert!(
        game.take(ALEX)
            .iter()
            .all(|(id, _)| *id != cb::BLOCK_EVENT && *id != cb::SOUND)
    );
    game.ticks(1);
    let sent = game.take(ALEX);
    assert_eq!(sounds(&sent), [close]);
    assert_eq!(lid_counts(&sent), [0]);
    // Nothing more: the count is zero, no recheck is pending.
    game.ticks(6);
    assert!(lid_counts(&game.take(ALEX)).is_empty());

    // Opened and closed at G': `1 1` at G'+1, the close at G'+5.
    assert!(game.use_block(ALEX, pos));
    game.close(ALEX);
    assert_eq!(sounds(&game.take(ALEX)), [open]);
    game.ticks(1);
    assert_eq!(lid_counts(&game.take(ALEX)), [1]);
    game.ticks(3);
    assert!(lid_counts(&game.take(ALEX)).is_empty());
    game.ticks(1);
    let sent = game.take(ALEX);
    assert_eq!(sounds(&sent), [close]);
    assert_eq!(lid_counts(&sent), [0]);
}

#[test]
fn lid_event_waits_while_frozen() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    game.state.tick_freeze(true);
    game.ticks(1);
    game.take_all();
    // The open sound at once; the lid event waits for a tick that runs.
    assert!(game.use_block(ALEX, pos));
    assert_eq!(
        sounds(&game.take(ALEX)),
        [sound_id("minecraft:block.chest.open")]
    );
    game.ticks(10);
    assert!(lid_counts(&game.take(ALEX)).is_empty());
    // The recheck does not run while frozen either: closing is not noticed.
    game.close(ALEX);
    game.ticks(10);
    let sent = game.take(ALEX);
    assert!(sounds(&sent).is_empty());
    assert!(lid_counts(&sent).is_empty());
    // One step: the lid event; the recheck is due four steps later.
    assert!(game.state.tick_step(1));
    game.ticks(1);
    assert_eq!(lid_counts(&game.take(ALEX)), [1]);
    assert!(game.state.tick_step(3));
    game.ticks(3);
    assert!(lid_counts(&game.take(ALEX)).is_empty());
    assert!(game.state.tick_step(1));
    game.ticks(1);
    let sent = game.take(ALEX);
    assert_eq!(sounds(&sent), [sound_id("minecraft:block.chest.close")]);
    assert_eq!(lid_counts(&sent), [0]);
}

#[test]
fn recheck_is_saved_block_tick() {
    let mut game = Game::new();
    let pos = game.base;
    let chest = state_of("minecraft:chest", &[]);
    game.place(pos, chest);
    assert!(game.use_block(ALEX, pos));
    let now = game.state.game_time();
    let chest_ticks = |ticks: &plank_world::ScheduledTicks| -> Vec<(BlockPos, i32)> {
        ticks
            .blocks
            .pack(now)
            .iter()
            .filter(|t| t.kind == plank_game::world::block_id(chest))
            .map(|t| (t.pos, t.delay))
            .collect()
    };
    let live = game.state.world.chunks.get(pos.chunk()).unwrap();
    assert_eq!(chest_ticks(live.scheduled_ticks()), [(pos, 5)]);
    // The recheck is part of the saved chunk.
    game.state.shutdown();
    game.storage.complete_all();
    let saved = game
        .storage
        .chunk(ChunkKey::new(game.state.world.level, pos.chunk()))
        .expect("the chunk was saved");
    assert_eq!(chest_ticks(saved.scheduled_ticks()), [(pos, 5)]);
}

#[test]
fn reopen_without_decode() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    game.edit_nbt(pos, |nbt| {
        nbt.insert(ITEMS, items_list(&[(0, "minecraft:dirt", 3)]));
    });
    assert!(game.use_block(ALEX, pos));
    let store = |game: &Game| {
        game.state
            .block_changes
            .context
            .block_entities
            .generation(pos)
    };
    let first = store(&game).expect("decoded when opened");
    assert_eq!(game.state.containers.viewers[&ALEX].generations[0], first);
    game.close(ALEX);
    game.ticks(10);
    // Reopened: the same live entry, no decode.
    assert!(game.use_block(ALEX, pos));
    assert_eq!(store(&game), Some(first));
    assert_eq!(game.state.containers.viewers[&ALEX].generations[0], first);
    let sent = game.take(ALEX);
    let content = &decode::<ContainerSetContent>(&sent, cb::CONTAINER_SET_CONTENT)[0];
    assert_eq!(content.items[0], encode_stack(&stack("minecraft:dirt", 3)));
}

#[test]
fn raw_write_invalidates_and_closes_menu() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    assert!(game.use_block(ALEX, pos));
    game.ticks(1);
    game.take(ALEX);
    // A raw block-entity write (a `/setblock` NBT merge) drops the live entry.
    game.edit_nbt(pos, |nbt| {
        nbt.insert(ITEMS, items_list(&[(0, "minecraft:stone", 1)]));
    });
    assert!(
        game.state
            .block_changes
            .context
            .block_entities
            .get(pos)
            .is_none()
    );
    // A click now finds no container behind the menu: nothing moves.
    game.shift_click(ALEX, 0);
    assert_eq!(
        game.state.players[&ALEX].inventory().items.stack(8),
        Some(ItemStack::EMPTY)
    );
    game.ticks(1);
    let sent = game.take(ALEX);
    assert_eq!(
        decode::<ContainerClose>(&sent, cb::CONTAINER_CLOSE)[0].container_id,
        VarInt(1)
    );
    assert_eq!(game.open_id(ALEX), None);
    // The written items are what the chest holds.
    let (contents, _) = ContainerContents::decode(&game.nbt(pos), 27);
    assert_eq!(contents.get(0).stack(), Some(&stack("minecraft:stone", 1)));
}

#[test]
fn items_written_through_after_click() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:barrel", &[]));
    game.set_item(ALEX, 2, stack("minecraft:oak_log", 4));
    assert!(game.use_block(ALEX, pos));
    game.state
        .world
        .chunks
        .get_mut(pos.chunk())
        .unwrap()
        .mark_saved();
    // Hotbar slot 2 is menu slot 56: in the block entity's NBT inside the click handler.
    game.shift_click(ALEX, 56);
    let (contents, _) = ContainerContents::decode(&game.nbt(pos), 27);
    assert_eq!(
        contents.get(0).stack(),
        Some(&stack("minecraft:oak_log", 4))
    );
    assert!(
        game.state
            .world
            .chunks
            .get(pos.chunk())
            .unwrap()
            .is_unsaved()
    );
    // The live entry is the same one, with its change count committed.
    let live = game
        .state
        .block_changes
        .context
        .block_entities
        .get(pos)
        .unwrap();
    assert_eq!(live.contents().unwrap().changes(), 0);
    assert_eq!(
        live.contents().unwrap().get(0).stack(),
        Some(&stack("minecraft:oak_log", 4))
    );
}

// =============================================================================================
// Crafters (M9 D29)
// =============================================================================================

/// The data slot updates in `packets`: `(id, value)`.
fn data_updates(packets: &[(i32, Bytes)]) -> Vec<(i16, i16)> {
    decode::<play::ContainerSetData>(packets, cb::CONTAINER_SET_DATA)
        .iter()
        .map(|data| (data.id, data.value))
        .collect()
}

/// The result previews (slot 45 of window `container_id`) in `packets`.
fn previews(packets: &[(i32, Bytes)], container_id: i32) -> Vec<ContainerSetSlot> {
    decode::<ContainerSetSlot>(packets, cb::CONTAINER_SET_SLOT)
        .into_iter()
        .filter(|slot| slot.container_id == VarInt(container_id) && slot.slot == 45)
        .collect()
}

#[test]
fn crafter_menu_opens_with_data_and_preview() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:crafter", &[]));
    game.edit_nbt(pos, |nbt| {
        nbt.insert(ITEMS, items_list(&[(4, "minecraft:oak_log", 2)]));
        nbt.insert("disabled_slots", Tag::IntArray(vec![0, 8]));
    });
    assert!(game.use_block(ALEX, pos));
    let sent = game.take(ALEX);
    // No open sound; the preview is slot 45 of the full content, not a packet of its own.
    assert_eq!(
        ids(&sent)[..3],
        [
            cb::OPEN_SCREEN,
            cb::CONTAINER_SET_CONTENT,
            cb::CONTAINER_SET_DATA
        ]
    );
    let screen = &decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0];
    assert_eq!(
        Some(screen.menu_type.0),
        plank_game::menu::chest::menu_type_id("minecraft:crafter_3x3")
    );
    assert_eq!(
        screen.title,
        TextComponent::translatable("container.crafter", Vec::new())
    );
    let id = screen.container_id.0;
    assert!(previews(&sent, id).is_empty());
    let content = &decode::<ContainerSetContent>(&sent, cb::CONTAINER_SET_CONTENT)[0];
    assert_eq!(content.items.len(), 46);
    assert_eq!(
        content.items[45],
        encode_stack(&stack("minecraft:oak_planks", 4))
    );
    assert_eq!(
        data_updates(&sent),
        vec![
            (0, 1),
            (1, 0),
            (2, 0),
            (3, 0),
            (4, 0),
            (5, 0),
            (6, 0),
            (7, 0),
            (8, 1),
            (9, 0)
        ]
    );
    // Nothing changes: no preview again.
    game.ticks(2);
    assert!(previews(&game.take(ALEX), id).is_empty());
}

#[test]
fn crafter_preview_follows_the_grid() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:crafter", &[]));
    game.set_item(ALEX, 0, stack("minecraft:oak_log", 1));
    assert!(game.use_block(ALEX, pos));
    let id = game.open_id(ALEX).unwrap();
    assert!(previews(&game.take(ALEX), id).is_empty());
    // The hotbar's first slot is menu slot 36: the log goes into the grid.
    game.shift_click(ALEX, 36);
    let sent = game.take(ALEX);
    let preview = &previews(&sent, id)[0];
    assert_eq!(
        preview.stack,
        encode_stack(&stack("minecraft:oak_planks", 4))
    );
    // After the grid slot, with the click's last state id.
    assert_eq!(preview.state_id, VarInt(game.state_id(ALEX)));
    let slots: Vec<i16> = decode::<ContainerSetSlot>(&sent, cb::CONTAINER_SET_SLOT)
        .into_iter()
        .filter(|slot| slot.container_id == VarInt(id))
        .map(|slot| slot.slot)
        .collect();
    assert_eq!(slots.last(), Some(&45));
    // And back: the preview empties.
    game.shift_click(ALEX, 0);
    let sent = game.take(ALEX);
    assert_eq!(
        previews(&sent, id)[0].stack,
        encode_stack(&ItemStack::EMPTY)
    );
}

#[test]
fn crafter_disabled_slots_from_packet() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:crafter", &[]));
    game.edit_nbt(pos, |nbt| {
        nbt.insert(ITEMS, items_list(&[(4, "minecraft:stone", 1)]));
    });
    assert!(game.use_block(ALEX, pos));
    let id = game.open_id(ALEX).unwrap();
    game.take(ALEX);
    // Slot 2 disabled: written through at once, the data slot at the next broadcast.
    super::slot_state_changed(&mut game.state, ALEX, id, 2, false);
    assert_eq!(game.nbt(pos).int_array("disabled_slots"), Some(&[2][..]));
    game.ticks(1);
    assert_eq!(data_updates(&game.take(ALEX)), vec![(2, 1)]);
    // A slot holding an item, a wrong window and slots outside the grid are ignored.
    super::slot_state_changed(&mut game.state, ALEX, id, 4, false);
    super::slot_state_changed(&mut game.state, ALEX, id + 1, 3, false);
    super::slot_state_changed(&mut game.state, ALEX, id, 9, false);
    game.ticks(1);
    assert!(data_updates(&game.take(ALEX)).is_empty());
    assert_eq!(game.nbt(pos).int_array("disabled_slots"), Some(&[2][..]));
    // A disabled slot takes nothing: a shift-click from the hotbar skips it.
    game.set_item(ALEX, 0, stack("minecraft:dirt", 1));
    game.shift_click(ALEX, 36);
    let (contents, _) = ContainerContents::decode(&game.nbt(pos), 9);
    assert!(contents.get(2).is_empty());
    assert_eq!(contents.get(0).stack(), Some(&stack("minecraft:dirt", 1)));
    // Enabled again.
    super::slot_state_changed(&mut game.state, ALEX, id, 2, true);
    game.ticks(1);
    assert_eq!(data_updates(&game.take(ALEX)), vec![(2, 0)]);
}

#[test]
fn crafter_trigger_shows_in_the_menu() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:crafter", &[]));
    assert!(game.use_block(ALEX, pos));
    game.take(ALEX);
    // A redstone block above powers it: `triggered` reaches the data slot 9.
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    let redstone = state_of("minecraft:redstone_block", &[]);
    assert!(
        game.state
            .level_blocks()
            .set_block_default(above, redstone, UpdateFlags::ALL)
    );
    game.ticks(1);
    assert_eq!(data_updates(&game.take(ALEX)), vec![(9, 1)]);
}

// =============================================================================================
// Furnaces and brewing stands (M9b D30)
// =============================================================================================

/// Changes the live block entity at `pos` as a ticker would (no `setChanged`).
fn tick_keys(game: &mut Game, pos: BlockPos, change: impl FnOnce(&mut LiveState)) {
    let mut world = game.state.level_blocks();
    plank_game::block_entity::with_live_ticking(&mut world, pos, |_, live| change(&mut live.state))
        .unwrap();
}

#[test]
fn menus_open_for_furnaces_and_brewing() {
    let menu_id = |name: &str| {
        i32::try_from(
            plank_data::registry::static_registry("minecraft:menu")
                .unwrap()
                .id_of(name)
                .unwrap(),
        )
        .unwrap()
    };
    for (name, menu_type, title, slots) in [
        (
            "minecraft:furnace",
            menu_id("minecraft:furnace"),
            "container.furnace",
            39,
        ),
        (
            "minecraft:smoker",
            menu_id("minecraft:smoker"),
            "container.smoker",
            39,
        ),
        (
            "minecraft:blast_furnace",
            menu_id("minecraft:blast_furnace"),
            "container.blast_furnace",
            39,
        ),
        (
            "minecraft:brewing_stand",
            menu_id("minecraft:brewing_stand"),
            "container.brewing",
            41,
        ),
    ] {
        let mut game = Game::new();
        let pos = game.base;
        game.place(pos, state_of(name, &[]));
        assert!(game.use_block(ALEX, pos), "{name}");
        let sent = game.take(ALEX);
        // No open sound; the content, then the four data slots in index order.
        assert_eq!(
            ids(&sent)[..6],
            [
                cb::OPEN_SCREEN,
                cb::CONTAINER_SET_CONTENT,
                cb::CONTAINER_SET_DATA,
                cb::CONTAINER_SET_DATA,
                cb::CONTAINER_SET_DATA,
                cb::CONTAINER_SET_DATA
            ],
            "{name}"
        );
        let screen = &decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0];
        assert_eq!(screen.menu_type, VarInt(menu_type), "{name}");
        assert_eq!(screen.title, TextComponent::translatable(title, Vec::new()));
        let content = &decode::<ContainerSetContent>(&sent, cb::CONTAINER_SET_CONTENT)[0];
        assert_eq!(content.items.len(), slots, "{name}");
        assert_eq!(data_updates(&sent), vec![(0, 0), (1, 0), (2, 0), (3, 0)]);
        // Nothing changes: nothing more.
        game.ticks(2);
        assert!(data_updates(&game.take(ALEX)).is_empty(), "{name}");
    }

    // A burning furnace shows its keys at once; a click into its input applies the slot-0
    // rule, written through and shown with the next broadcast.
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:furnace", &[]));
    game.edit_nbt(pos, |nbt| {
        nbt.insert("lit_time_remaining", 1500);
        nbt.insert("lit_total_time", 1600);
        nbt.insert("cooking_time_spent", 5);
        nbt.insert("cooking_total_time", 1);
    });
    game.set_item(ALEX, 0, stack("minecraft:raw_iron", 1));
    assert!(game.use_block(ALEX, pos));
    let sent = game.take(ALEX);
    assert_eq!(
        data_updates(&sent),
        vec![(0, 1500), (1, 1600), (2, 5), (3, 1)]
    );
    // The hotbar's first slot is menu slot 30: the click's own broadcast shows the rule's
    // timer and total, after the slot updates.
    game.shift_click(ALEX, 30);
    let sent = game.take(ALEX);
    assert_eq!(data_updates(&sent), vec![(2, 0), (3, 200)]);
    let order = ids(&sent);
    let last_slot = order.iter().rposition(|&id| id == cb::CONTAINER_SET_SLOT);
    let first_data = order.iter().position(|&id| id == cb::CONTAINER_SET_DATA);
    assert!(last_slot.is_some_and(|slot| first_data.is_some_and(|data| slot < data)));
    let nbt = game.nbt(pos);
    assert_eq!(nbt.get("cooking_time_spent"), Some(&Tag::Int(0)));
    assert_eq!(nbt.get("cooking_total_time"), Some(&Tag::Int(200)));
    game.ticks(1);
    assert!(data_updates(&game.take(ALEX)).is_empty());
}

#[test]
fn the_26_3_menu_ids_are_unchanged() {
    let menu_26_3 =
        plank_data::registry::static_registry_for(plank_data::GameVersion::V26_3, "minecraft:menu")
            .unwrap();
    for (name, id) in [
        ("minecraft:furnace", 14),
        ("minecraft:smoker", 22),
        ("minecraft:blast_furnace", 10),
        ("minecraft:brewing_stand", 11),
        ("minecraft:shulker_box", 20),
    ] {
        assert_eq!(menu_26_3.id_of(name), Some(id), "{name}");
    }
}

#[test]
fn data_slots_refreshed_before_broadcast() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:furnace", &[]));
    assert!(game.use_block(ALEX, pos));
    let id = game.open_id(ALEX).unwrap();
    game.take(ALEX);
    // A change of the live block entity reaches the viewer with the next menu broadcast,
    // changed slots only, in index order. Only values the furnace's own ticker leaves alone
    // on an idle furnace (unlit, timer 0, no input) are changed: the lit total and the
    // cooking total, so the real ticker running in the same ticks changes nothing more.
    tick_keys(&mut game, pos, |state| {
        if let LiveState::Furnace(_, keys) = state {
            keys.lit_total_time = 1600;
            keys.cooking_total_time = 200;
        }
    });
    game.ticks(1);
    assert_eq!(data_updates(&game.take(ALEX)), vec![(1, 1600), (3, 200)]);
    tick_keys(&mut game, pos, |state| {
        if let LiveState::Furnace(_, keys) = state {
            keys.lit_total_time = 1200;
            keys.cooking_total_time = 100;
        }
    });
    game.ticks(1);
    assert_eq!(data_updates(&game.take(ALEX)), vec![(1, 1200), (3, 100)]);
    // A slot and the data together: the slot update first, then the data (fuel without an
    // input leaves the furnace idle).
    tick_keys(&mut game, pos, |state| {
        if let LiveState::Furnace(container, keys) = state {
            container
                .contents
                .set(1, ItemSlot::from_stack(stack("minecraft:coal", 3)));
            container.contents.take_changes();
            keys.lit_total_time = 800;
        }
    });
    game.ticks(1);
    let sent = game.take(ALEX);
    let menu_packets: Vec<i32> = ids(&sent)
        .into_iter()
        .filter(|&id| id == cb::CONTAINER_SET_SLOT || id == cb::CONTAINER_SET_DATA)
        .collect();
    assert_eq!(
        menu_packets,
        [cb::CONTAINER_SET_SLOT, cb::CONTAINER_SET_DATA]
    );
    let slot = &decode::<ContainerSetSlot>(&sent, cb::CONTAINER_SET_SLOT)[0];
    assert_eq!((slot.container_id, slot.slot), (VarInt(id), 1));
    assert_eq!(data_updates(&sent), vec![(1, 800)]);
    // Nothing changed: nothing sent.
    game.ticks(1);
    assert!(data_updates(&game.take(ALEX)).is_empty());

    // A brewing stand's counts, in its order. Again only values an idle stand's ticker leaves
    // alone (no brew running, fuel left, no reagent): the fuel and the totals.
    let stand = BlockPos::new(pos.x, pos.y, pos.z + 1);
    game.place(stand, state_of("minecraft:brewing_stand", &[]));
    assert!(game.use_block(ALEX, stand));
    game.take(ALEX);
    tick_keys(&mut game, stand, |state| {
        if let LiveState::Brewing(_, keys) = state {
            keys.fuel = 19;
            keys.total_brew_time = 400;
            keys.total_fuel = 20;
        }
    });
    game.ticks(1);
    assert_eq!(
        data_updates(&game.take(ALEX)),
        vec![(1, 19), (2, 400), (3, 20)]
    );
    tick_keys(&mut game, stand, |state| {
        if let LiveState::Brewing(_, keys) = state {
            keys.fuel = 18;
        }
    });
    game.ticks(1);
    assert_eq!(data_updates(&game.take(ALEX)), vec![(1, 18)]);
    game.ticks(1);
    assert!(data_updates(&game.take(ALEX)).is_empty());
}

/// D26 (lead), M10 D16 (S6): taking a smelted result from a furnace menu pays the furnace's
/// `RecipesUsed` experience at the player's feet (vanilla `getRecipesToAwardAndPopExperience`
/// adds the orbs recipe by recipe, each paired at once), then awards the used recipes the
/// player did not know in one `recipe_book_add`, before the click's slot updates, and clears
/// `RecipesUsed`.
#[test]
fn furnace_result_take_awards_recipes() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:furnace", &[]));
    let used = Compound::new()
        .with("minecraft:iron_ingot_from_smelting_iron_ore", 2)
        .with("minecraft:iron_ingot_from_smelting_raw_iron", 1);
    game.edit_nbt(pos, |nbt| {
        nbt.insert(ITEMS, items_list(&[(2, "minecraft:iron_ingot", 3)]));
        nbt.insert("RecipesUsed", Tag::Compound(used));
    });
    let recipes = [
        manager()
            .by_id("minecraft:iron_ingot_from_smelting_iron_ore")
            .unwrap(),
        manager()
            .by_id("minecraft:iron_ingot_from_smelting_raw_iron")
            .unwrap(),
    ];
    let known = |game: &Game| {
        let ctx = game.state.players[&ALEX].recipes().ctx.clone();
        let shared = ctx.lock();
        recipes.map(|recipe| shared.book.contains(recipe))
    };
    assert_eq!(known(&game), [false, false]);
    assert!(game.use_block(ALEX, pos));
    game.take(ALEX);
    // The result (menu slot 2) shift-clicked into the hotbar.
    game.shift_click(ALEX, 2);
    let sent = game.take(ALEX);
    // First the orbs' pairing bundles (2 × 0.7 → 1 or 2, 1 × 0.7 → 0 or 1: one orb at least,
    // three at most), then the recipe book.
    let first_add = ids(&sent)
        .iter()
        .position(|&id| id == cb::RECIPE_BOOK_ADD)
        .expect("recipe_book_add");
    let orbs = &ids(&sent)[..first_add];
    assert!(
        !orbs.is_empty()
            && orbs.len() <= 12
            && orbs.chunks(4).all(|bundle| bundle
                == [
                    cb::BUNDLE_DELIMITER,
                    cb::ADD_ENTITY,
                    cb::SET_ENTITY_DATA,
                    cb::BUNDLE_DELIMITER
                ]),
        "{:?}",
        ids(&sent)
    );
    let orb_type = plank_game::entity::orb::orb_type_id();
    for add in decode::<AddEntity>(&sent[..first_add], cb::ADD_ENTITY) {
        assert_eq!(add.entity_type.0, orb_type);
    }
    let add = &decode::<RecipeBookAdd>(&sent, cb::RECIPE_BOOK_ADD)[0];
    assert!(!add.replace);
    let mut shown: Vec<i32> = add.entries.iter().map(|e| e.contents.id.0).collect();
    shown.sort_unstable();
    let mut expected: Vec<i32> = recipes
        .iter()
        .flat_map(|&recipe| manager().displays_of(recipe))
        .map(|display| i32::try_from(display.id).unwrap())
        .collect();
    expected.sort_unstable();
    assert_eq!(shown, expected);
    assert!(ids(&sent)[first_add + 1..].contains(&cb::CONTAINER_SET_SLOT));
    assert_eq!(known(&game), [true, true]);
    assert_eq!(
        game.state.players[&ALEX].inventory().items.stack(8),
        Some(stack("minecraft:iron_ingot", 3))
    );
    // Written through: the result is gone, the counts are cleared.
    let nbt = game.nbt(pos);
    let (contents, _) = ContainerContents::decode(&nbt, 3);
    assert!(contents.get(2).is_empty());
    assert_eq!(
        nbt.get("RecipesUsed"),
        Some(&Tag::Compound(Compound::new()))
    );
    // Nothing left for the tick to announce about them.
    game.ticks(1);
    let later = decode::<RecipeBookAdd>(&game.take(ALEX), cb::RECIPE_BOOK_ADD);
    assert!(
        later
            .iter()
            .flat_map(|add| &add.entries)
            .all(|e| !expected.contains(&e.contents.id.0)),
        "{later:?}"
    );
}

/// D26 (should): the recipe book places a cooking recipe into the open furnace's input
/// (written through, with the slot-0 rule; the slots reach the client with the next
/// broadcast), and answers a recipe whose ingredient is missing with `place_ghost_recipe`
/// after clearing the input into the inventory.
#[test]
fn furnace_recipe_book_places_the_input() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:furnace", &[]));
    let iron = manager()
        .by_id("minecraft:iron_ingot_from_smelting_iron_ore")
        .unwrap();
    let beef = manager().by_id("minecraft:cooked_beef").unwrap();
    let player = game.state.players.get_mut(&ALEX).unwrap();
    crate::game::recipes::award(player, &[iron, beef], true);
    game.set_item(ALEX, 0, stack("minecraft:iron_ore", 5));
    assert!(game.use_block(ALEX, pos));
    let id = game.open_id(ALEX).unwrap();
    game.take(ALEX);
    let place = |game: &mut Game, recipe: u16| {
        let display = manager().displays_of(recipe)[0].id;
        game.packet(
            ALEX,
            play::Serverbound::PlaceRecipe(PlaceRecipe {
                container_id: VarInt(id),
                recipe: VarInt(i32::try_from(display).unwrap()),
                use_max_items: false,
            }),
        );
    };
    let hotbar = |game: &Game| game.state.players[&ALEX].inventory().items.stack(0);
    place(&mut game, iron);
    let nbt = game.nbt(pos);
    let (contents, _) = ContainerContents::decode(&nbt, 3);
    assert_eq!(
        contents.get(0).stack(),
        Some(&stack("minecraft:iron_ore", 1))
    );
    assert_eq!(nbt.get("cooking_total_time"), Some(&Tag::Int(200)));
    assert_eq!(hotbar(&game), Some(stack("minecraft:iron_ore", 4)));
    assert!(decode::<PlaceGhostRecipe>(&game.take(ALEX), cb::PLACE_GHOST_RECIPE).is_empty());
    game.ticks(1);
    let input: Vec<ContainerSetSlot> =
        decode::<ContainerSetSlot>(&game.take(ALEX), cb::CONTAINER_SET_SLOT)
            .into_iter()
            .filter(|slot| slot.container_id == VarInt(id) && slot.slot == 0)
            .collect();
    assert_eq!(input.len(), 1);
    assert_eq!(
        input[0].stack,
        encode_stack(&stack("minecraft:iron_ore", 1))
    );
    // No beef: the ore goes back to the inventory, then the ghost recipe.
    place(&mut game, beef);
    let ghosts = decode::<PlaceGhostRecipe>(&game.take(ALEX), cb::PLACE_GHOST_RECIPE);
    assert_eq!(ghosts.len(), 1);
    assert_eq!(ghosts[0].container_id, VarInt(id));
    let (contents, _) = ContainerContents::decode(&game.nbt(pos), 3);
    assert!(contents.get(0).is_empty());
    assert_eq!(hotbar(&game), Some(stack("minecraft:iron_ore", 5)));
}

/// M11d BT: a chest boat opens its 27-slot menu (the chest title, the generic 9x3 type),
/// lending the boat's own saved items; a shift click writes them back to the boat, and the
/// menu closes when the boat leaves.
#[test]
fn chest_boat_menu_lends_and_writes_back_its_container() {
    let mut game = Game::new();
    let base = game.base;
    let at = plank_types::Vec3::new(
        f64::from(base.x) + 0.5,
        f64::from(base.y),
        f64::from(base.z) + 0.5,
    );
    let nbt = Compound::new().with("Items", items_list(&[(0, "minecraft:dirt", 5)]));
    let boat = game
        .state
        .summon_entity("minecraft:oak_chest_boat", at, Some(&nbt))
        .unwrap();
    game.take_all();
    super::open_chest_boat(&mut game.state, ALEX, boat);
    let sent = game.take(ALEX);
    let screen = &decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0];
    assert_eq!(screen.menu_type, VarInt(2), "generic 9x3");
    assert_eq!(
        screen.title,
        TextComponent::translatable("container.chest", Vec::new())
    );
    let content = &decode::<ContainerSetContent>(&sent, cb::CONTAINER_SET_CONTENT)[0];
    assert_eq!(content.items.len(), 63);
    assert_eq!(content.items[0], encode_stack(&stack("minecraft:dirt", 5)));

    let container_of = |game: &Game| {
        game.state
            .block_changes
            .context
            .entities
            .get(boat)
            .and_then(|entity| match &entity.kind {
                plank_game::entity::EntityKind::Vehicle(vehicle) => match &vehicle.data {
                    plank_game::entity::vehicle::record::VehicleData::Boat(data) => {
                        data.container.clone()
                    }
                    plank_game::entity::vehicle::record::VehicleData::Minecart(_) => None,
                },
                _ => None,
            })
            .unwrap()
    };
    game.shift_click(ALEX, 0);
    assert!(
        container_of(&game).slots(27).iter().all(ItemSlot::is_empty),
        "the click wrote back: {:?}",
        container_of(&game)
    );
    assert!((0..36).any(|slot| {
        game.state.players[&ALEX]
            .inventory()
            .items
            .stack(slot)
            .is_some_and(|held| held.count() == 5)
    }));

    // Removing the boat invalidates the menu at the next tick and closes it.
    let _ = game
        .state
        .block_changes
        .context
        .entities
        .remove(boat, plank_game::entity::RemovalReason::Discarded);
    game.ticks(2);
    assert_eq!(game.open_id(ALEX), None);
}

/// M11d BT: sneaking at a chest boat opens its menu through the interact packet (a player
/// with a free seat and no sneak would ride instead, wired elsewhere).
#[test]
fn chest_boat_interact_opens_the_menu_when_sneaking() {
    let mut game = Game::new();
    let base = game.base;
    let at = plank_types::Vec3::new(
        f64::from(base.x) + 0.5,
        f64::from(base.y),
        f64::from(base.z) + 0.5,
    );
    let boat = game
        .state
        .summon_entity("minecraft:oak_chest_boat", at, None)
        .unwrap();
    game.take_all();
    // The client reports itself loaded before interactions are handled.
    game.packet(ALEX, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    game.state
        .handle_interact(ALEX, boat, 0, plank_types::Vec3::default(), true);
    assert!(
        game.open_id(ALEX).is_some(),
        "sneak interact opens a menu: boat={:?} player={:?}",
        game.state
            .block_changes
            .context
            .entities
            .get(boat)
            .map(|e| (e.base.pos, e.base.is_alive())),
        game.state.players[&ALEX].pos(),
    );
    let sent = game.take(ALEX);
    assert_eq!(
        decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0].title,
        TextComponent::translatable("container.chest", Vec::new())
    );
}

/// M11d MH: a chest minecart's menu is the same entity container target. Its saved `Items`
/// are lent to the menu and written back, with no open sound (a minecart container has no
/// opener counter events), and the menu is the generic 9x3 chest one.
#[test]
fn chest_minecart_menu_lends_its_container() {
    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let cart = game
        .state
        .summon_entity("minecraft:chest_minecart", feet, None)
        .expect("a chest minecart");
    let mut contents = ContainerContents::empty(27);
    contents.set(0, ItemSlot::from_stack(stack("minecraft:diamond", 3)));
    cart_container_mut(&mut game, cart).set_slots(contents.slots());
    assert!(super::open_entity_container(&mut game.state, ALEX, cart));
    let sent = game.take(ALEX);
    assert!(!ids(&sent).contains(&cb::SOUND), "no open sound");
    let screen = &decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0];
    assert_eq!(screen.menu_type, VarInt(2));
    assert_eq!(
        screen.title,
        TextComponent::translatable("container.chest", Vec::new())
    );
    let content = &decode::<ContainerSetContent>(&sent, cb::CONTAINER_SET_CONTENT)[0];
    assert_eq!(content.items.len(), 63);
    assert_eq!(
        content.items[0],
        encode_stack(&stack("minecraft:diamond", 3))
    );
    // A shift-click from the hotbar goes into the cart's first free slot.
    game.set_item(ALEX, 0, stack("minecraft:stone", 5));
    game.shift_click(ALEX, 54);
    game.take(ALEX);
    game.close(ALEX);
    let saved = cart_container(&game, cart);
    assert_eq!(
        saved[0],
        ItemSlot::from_stack(stack("minecraft:diamond", 3))
    );
    assert_eq!(saved[1], ItemSlot::from_stack(stack("minecraft:stone", 5)));
    // The menu is closed and the cart stays valid: reopening lends the same slots.
    assert_eq!(game.open_id(ALEX), None);
    assert!(super::open_entity_container(&mut game.state, ALEX, cart));
    game.take(ALEX);
    // Removing the cart invalidates the menu at the next tick and closes it.
    let _ = game
        .state
        .block_changes
        .context
        .entities
        .remove(cart, plank_game::entity::RemovalReason::Discarded);
    game.ticks(2);
    assert_eq!(game.open_id(ALEX), None);
}

/// A minecart's saved container, mutably.
fn cart_container_mut(
    game: &mut Game,
    cart: i32,
) -> &mut plank_game::entity::vehicle::record::ContainerData {
    let entity = game
        .state
        .block_changes
        .context
        .entities
        .get_mut(cart)
        .expect("the cart");
    let plank_game::entity::EntityKind::Vehicle(vehicle) = &mut entity.kind else {
        panic!("a vehicle")
    };
    let plank_game::entity::vehicle::record::VehicleData::Minecart(data) = &mut vehicle.data else {
        panic!("a minecart")
    };
    data.container.as_mut().expect("its container")
}

/// A minecart's saved slots.
fn cart_container(game: &Game, cart: i32) -> Vec<ItemSlot> {
    let entity = game
        .state
        .block_changes
        .context
        .entities
        .get(cart)
        .expect("the cart");
    let plank_game::entity::EntityKind::Vehicle(vehicle) = &entity.kind else {
        panic!("a vehicle")
    };
    let plank_game::entity::vehicle::record::VehicleData::Minecart(data) = &vehicle.data else {
        panic!("a minecart")
    };
    data.container.as_ref().expect("its container").slots(27)
}

/// Adds a mob of `name` at `pos` to the level; its id.
fn add_mob(game: &mut Game, name: &str, pos: plank_types::Vec3) -> i32 {
    let (mut world, _players) = game.state.entity_phase_parts();
    let type_id = plank_game::entity::types::type_id(name).unwrap();
    let entity = plank_game::entity::mob::spawn::create(&mut world, type_id, pos);
    plank_game::entity::mob::spawn::add_mob(
        &mut world,
        entity,
        plank_game::hooks::SpawnReason::Command,
    )
    .unwrap()
}

/// Mounts the player of `connection` on `mount`.
fn mount(game: &mut Game, connection: ConnectionId, mount: i32) {
    let player_id = game.state.players[&connection].entity_id();
    let (mut world, mut players) = game.state.entity_phase_parts();
    assert!(plank_game::entity::mount::mount_player(
        &mut world,
        &mut players,
        player_id,
        mount
    ));
}

/// Sends the inventory key.
fn open_inventory(game: &mut Game, connection: ConnectionId) {
    let player_id = game.state.players[&connection].entity_id();
    game.packet(
        connection,
        play::Serverbound::PlayerCommand(play::PlayerCommand {
            entity_id: VarInt(player_id),
            action: VarInt(play::player_command_action::OPEN_INVENTORY),
            data: VarInt(0),
        }),
    );
}

fn mount_opens(
    game: &mut Game,
    connection: ConnectionId,
) -> Vec<plank_protocol::packets::play::MountScreenOpen> {
    decode::<plank_protocol::packets::play::MountScreenOpen>(
        &game.take(connection),
        cb::MOUNT_SCREEN_OPEN,
    )
}

#[test]
fn the_inventory_key_opens_a_tamed_horses_mount_screen() {
    use plank_items::components::equippable::EquipmentSlot;
    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let horse = add_mob(&mut game, "minecraft:horse", feet);
    mount(&mut game, ALEX, horse);
    // An untamed horse does not open its screen.
    open_inventory(&mut game, ALEX);
    assert!(mount_opens(&mut game, ALEX).is_empty());
    if let plank_game::entity::EntityKind::Mob(mob) = &mut game
        .state
        .block_changes
        .context
        .entities
        .get_mut(horse)
        .unwrap()
        .kind
        && let plank_game::entity::mob::species::Species::Horse(data) = &mut mob.species
    {
        data.tame.tame = true;
    }
    open_inventory(&mut game, ALEX);
    let opens = mount_opens(&mut game, ALEX);
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].entity_id, horse);
    assert_eq!(opens[0].inventory_columns, VarInt(0));
    let container_id = opens[0].container_id.0;
    assert_eq!(game.open_id(ALEX), Some(container_id));
    // A saddle quick-moved from the player's inventory reaches the horse's equipment.
    game.set_item(ALEX, 9, stack("minecraft:saddle", 1));
    game.shift_click(ALEX, 2);
    let entity = game
        .state
        .block_changes
        .context
        .entities
        .get(horse)
        .unwrap();
    let plank_game::entity::EntityKind::Mob(mob) = &entity.kind else {
        panic!()
    };
    assert_eq!(
        mob.mob.equipment.get(EquipmentSlot::Saddle).item(),
        ItemId::from_name("minecraft:saddle").unwrap()
    );
    game.close(ALEX);
    assert_eq!(game.open_id(ALEX), None);
}

/// The mount screen announces a change as the official slot does. Putting a saddle in posts
/// `equip` twice (the slot, then the mount's equipment). Taking it out posts `unequip` once by
/// a plain click, twice by a number key, and not at all by a shift click, which empties the
/// worn stack in place before either of them looks.
#[test]
fn a_mount_screen_change_posts_equip_and_unequip() {
    use plank_game::entity::EntityRef;
    use plank_game::world::game_event::GameEvent;

    fn equipment_posts(game: &mut Game) -> Vec<(GameEvent, Option<EntityRef>)> {
        game.state
            .take_captured_game_events()
            .into_iter()
            .filter(|post| [GameEvent::EQUIP, GameEvent::UNEQUIP].contains(&post.event))
            .map(|post| (post.event, post.context.source))
            .collect()
    }

    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let horse = add_mob(&mut game, "minecraft:horse", feet);
    mount(&mut game, ALEX, horse);
    let entity = game
        .state
        .block_changes
        .context
        .entities
        .get_mut(horse)
        .unwrap();
    entity.base.tick_count = 1;
    if let plank_game::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let plank_game::entity::mob::species::Species::Horse(data) = &mut mob.species
    {
        data.tame.tame = true;
    }
    game.state.capture_game_events(feet);
    open_inventory(&mut game, ALEX);
    assert!(game.open_id(ALEX).is_some());
    game.set_item(ALEX, 9, stack("minecraft:saddle", 1));
    equipment_posts(&mut game);
    let source = Some(EntityRef::Stored(horse));
    let equip = (GameEvent::EQUIP, source);
    let unequip = (GameEvent::UNEQUIP, source);
    game.shift_click(ALEX, 2);
    assert_eq!(equipment_posts(&mut game), [equip, equip]);
    game.shift_click(ALEX, 0);
    assert_eq!(equipment_posts(&mut game), []);

    // The shift click out left the saddle in the last hotbar slot (menu slot 37).
    game.shift_click(ALEX, 37);
    assert_eq!(equipment_posts(&mut game), [equip, equip]);
    game.click(ALEX, 0, 0, ClickType::Pickup);
    assert_eq!(equipment_posts(&mut game), [unequip]);
    game.click(ALEX, 0, 0, ClickType::Pickup);
    assert_eq!(equipment_posts(&mut game), [equip, equip]);
    // Number key 1 moves the saddle to an empty hotbar slot.
    game.click(ALEX, 0, 0, ClickType::Swap);
    assert_eq!(equipment_posts(&mut game), [unequip, unequip]);
}

#[test]
fn the_inventory_key_opens_a_camels_mount_screen() {
    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let camel = add_mob(&mut game, "minecraft:camel", feet);
    mount(&mut game, ALEX, camel);
    open_inventory(&mut game, ALEX);
    let opens = mount_opens(&mut game, ALEX);
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].entity_id, camel);
}

#[test]
fn the_inventory_key_opens_a_chested_llamas_mount_screen() {
    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let llama = add_mob(&mut game, "minecraft:llama", feet);
    mount(&mut game, ALEX, llama);
    if let plank_game::entity::EntityKind::Mob(mob) = &mut game
        .state
        .block_changes
        .context
        .entities
        .get_mut(llama)
        .unwrap()
        .kind
        && let plank_game::entity::mob::species::Species::Llama(data) = &mut mob.species
    {
        data.horse.tame.tame = true;
        data.strength = 3;
        data.chested = true;
        data.create_inventory();
        data.horse
            .inventory
            .set(0, ItemSlot::from_stack(stack("minecraft:gold_block", 2)));
    }
    open_inventory(&mut game, ALEX);
    let opens = mount_opens(&mut game, ALEX);
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].entity_id, llama);
    assert_eq!(
        opens[0].inventory_columns,
        VarInt(3),
        "three columns for a strength-3 chested llama"
    );
    // The chest slot is the menu's first external slot; quick-moving it reaches the player.
    game.shift_click(ALEX, 2);
    let emptied = {
        let entity = game
            .state
            .block_changes
            .context
            .entities
            .get(llama)
            .unwrap();
        let plank_game::entity::EntityKind::Mob(mob) = &entity.kind else {
            panic!()
        };
        let plank_game::entity::mob::species::Species::Llama(data) = &mob.species else {
            panic!()
        };
        data.horse.inventory.get(0).stack().is_none()
    };
    assert!(emptied, "the chest slot emptied");
    let gold = ItemId::from_name("minecraft:gold_block").unwrap();
    assert!(
        (0..36).any(|slot| game.state.players[&ALEX]
            .inventory()
            .items
            .stack(slot)
            .is_some_and(|stack| stack.item() == gold)),
        "the gold block reached the player"
    );
}

/// A chested donkey's mount screen shows five chest columns and lends the chest: a quick
/// moved chest stack leaves the mount for the player.
#[test]
fn a_chested_donkeys_mount_screen_lends_its_chest() {
    use plank_game::entity::EntityKind;
    use plank_game::entity::mob::species::Species;
    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let donkey = add_mob(&mut game, "minecraft:donkey", feet);
    mount(&mut game, ALEX, donkey);
    {
        let entity = game
            .state
            .block_changes
            .context
            .entities
            .get_mut(donkey)
            .unwrap();
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!()
        };
        let Species::Donkey(data) = &mut mob.species else {
            panic!()
        };
        data.horse.tame.tame = true;
        data.chest.chested = true;
        data.horse
            .inventory
            .set(2, ItemSlot::from_stack(stack("minecraft:dirt", 7)));
    }
    open_inventory(&mut game, ALEX);
    let opens = mount_opens(&mut game, ALEX);
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].inventory_columns, VarInt(5));
    // Menu slot 2 is the first chest slot: a quick move sends it to the player.
    game.shift_click(ALEX, 2);
    let entity = game
        .state
        .block_changes
        .context
        .entities
        .get(donkey)
        .unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!()
    };
    let Species::Donkey(data) = &mob.species else {
        panic!()
    };
    assert!(data.horse.inventory.get(2).is_empty());
    assert_eq!(
        game.state.players[&ALEX].inventory().items.stack(8),
        Some(stack("minecraft:dirt", 7)),
        "the hotbar from the right"
    );
}

/// M11d BT: Paper's `InventoryOpenEvent` is asked for an entity container's menu (the
/// player and the entity), and a cancel opens nothing while the window id stays spent.
#[test]
fn entity_container_menu_honours_a_cancelled_inventory_open() {
    use plank_game::hooks::HookId;
    use plank_game::hooks::recording::{Answer, Call, RecordingHooks};

    let mut game = Game::new();
    let feet = game.state.players[&ALEX].pos();
    let boat = game
        .state
        .summon_entity(
            "minecraft:oak_chest_boat",
            plank_types::Vec3::new(feet.x + 1.5, feet.y, feet.z),
            None,
        )
        .unwrap();
    let cart = game
        .state
        .summon_entity(
            "minecraft:chest_minecart",
            plank_types::Vec3::new(feet.x, feet.y, feet.z + 1.5),
            None,
        )
        .unwrap();
    game.take_all();
    let player_id = game.state.players[&ALEX].entity_id();
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::InventoryOpen, Answer::Cancel);
    game.state.block_changes.context.hooks = hooks.clone();
    super::open_chest_boat(&mut game.state, ALEX, boat);
    assert_eq!(game.open_id(ALEX), None, "the cancel opens nothing");
    assert!(decode::<OpenScreen>(&game.take(ALEX), cb::OPEN_SCREEN).is_empty());
    assert!(
        super::open_entity_container(&mut game.state, ALEX, cart),
        "the use is consumed"
    );
    assert_eq!(
        game.open_id(ALEX),
        None,
        "the cart's cancel opens nothing too"
    );
    assert!(decode::<OpenScreen>(&game.take(ALEX), cb::OPEN_SCREEN).is_empty());
    let calls = hooks.calls_of(HookId::InventoryOpen);
    let ids: Vec<(i32, i32)> = calls
        .iter()
        .map(|call| match call {
            Call::InventoryOpen(_, event) => (event.player.entity_id, event.entity),
            other => panic!("an inventory.open call: {other:?}"),
        })
        .collect();
    assert_eq!(ids, [(player_id, boat), (player_id, cart)]);

    // The window ids were spent before the events: the next open is past 1.
    hooks.allow(HookId::InventoryOpen);
    super::open_chest_boat(&mut game.state, ALEX, boat);
    let sent = game.take(ALEX);
    assert!(
        decode::<OpenScreen>(&sent, cb::OPEN_SCREEN)[0]
            .container_id
            .0
            > 1
    );
}

/// Opening a container block counts its statistic (and only it).
#[test]
fn opening_a_container_awards_its_statistic() {
    use plank_game::award::stat;
    use plank_game::stat::StatKey;

    let cases: [(&str, Option<&str>); 12] = [
        ("minecraft:chest", Some(stat::OPEN_CHEST)),
        ("minecraft:trapped_chest", Some(stat::TRIGGER_TRAPPED_CHEST)),
        ("minecraft:barrel", Some(stat::OPEN_BARREL)),
        ("minecraft:ender_chest", Some(stat::OPEN_ENDERCHEST)),
        ("minecraft:shulker_box", Some(stat::OPEN_SHULKER_BOX)),
        ("minecraft:dispenser", Some(stat::INSPECT_DISPENSER)),
        ("minecraft:dropper", Some(stat::INSPECT_DROPPER)),
        ("minecraft:hopper", Some(stat::INSPECT_HOPPER)),
        ("minecraft:furnace", Some(stat::INTERACT_WITH_FURNACE)),
        ("minecraft:smoker", Some(stat::INTERACT_WITH_SMOKER)),
        (
            "minecraft:blast_furnace",
            Some(stat::INTERACT_WITH_BLAST_FURNACE),
        ),
        (
            "minecraft:brewing_stand",
            Some(stat::INTERACT_WITH_BREWINGSTAND),
        ),
    ];
    let all = [
        stat::OPEN_CHEST,
        stat::TRIGGER_TRAPPED_CHEST,
        stat::OPEN_BARREL,
        stat::OPEN_ENDERCHEST,
        stat::OPEN_SHULKER_BOX,
        stat::INSPECT_DISPENSER,
        stat::INSPECT_DROPPER,
        stat::INSPECT_HOPPER,
        stat::INTERACT_WITH_FURNACE,
        stat::INTERACT_WITH_SMOKER,
        stat::INTERACT_WITH_BLAST_FURNACE,
        stat::INTERACT_WITH_BREWINGSTAND,
    ];
    for (block, expected) in cases {
        let mut game = Game::new();
        let pos = game.base;
        game.place(pos, state_of(block, &[]));
        assert!(game.use_block(ALEX, pos), "{block}");
        for stat in all {
            let count = game.state.players[&ALEX]
                .stats()
                .get(&StatKey::custom(stat));
            let want = i32::from(expected == Some(stat));
            assert_eq!(count, want, "{block}: {stat}");
        }
    }
}
