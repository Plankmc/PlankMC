//! The inventory packets through the game loop: join, held slot, creative slots, clicks, hand
//! swap, pick block, and the quit save.

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_game::world::events::WorldEvent;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_ports::{JoinRequest, Outbound, PlayerData, PlayerLoadResult, StoredPlayer, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::block::{PlayerAction, PlayerActionKind};
use plank_protocol::packets::play::inventory::{ChangedSlot, ClickType};
use plank_protocol::packets::play::{
    self, ContainerClick, ContainerSetContent, ContainerSetSlot, PickItemFromBlock, SetCarriedItem,
    SetCreativeModeSlot,
};
use plank_protocol::types::{DelimitedItem, DelimitedStack, HashedItem, HashedStack, VarInt};
use plank_types::{BlockPos, Difficulty, GameMode, GameProfile};

use crate::game::tests::{Channel, Recorder, pump, state_with};
use crate::game::{Inbound, ServerState};

const ALEX: u64 = 1;

fn world() -> WorldInfo {
    WorldInfo::transient(
        "world",
        5,
        plank_ports::SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    )
}

struct Game {
    state: ServerState,
    storage: Arc<plank_ports::testing::MemoryStorage>,
    channel: Channel,
    client: Recorder,
}

impl Game {
    fn new(stored: Option<StoredPlayer>) -> Self {
        let (mut state, storage, channel) = state_with(2, |_| {}, world());
        if let Some(stored) = stored {
            storage.script_player(
                GameProfile::offline("Alex").id,
                PlayerLoadResult::Loaded(Box::new(PlayerData {
                    stored,
                    raw: Arc::new(Compound::new()),
                })),
            );
        }
        let client = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection: ALEX,
                profile: GameProfile::offline("Alex"),
                client_info: None,
                address: None,
                sink: Box::new(client.clone()),
            }),
            Instant::now(),
        );
        pump(&mut state, &storage, &channel);
        assert!(state.players.contains_key(&ALEX));
        Self {
            state,
            storage,
            channel,
            client,
        }
    }

    fn packet(&mut self, packet: play::Serverbound) {
        self.state.handle(
            Inbound::Packet {
                connection: ALEX,
                packet,
            },
            Instant::now(),
        );
    }

    /// Bodies of the packets sent since the last call, with their ids.
    fn take(&self) -> Vec<(i32, Bytes)> {
        let mut sent = self.client.0.lock().unwrap();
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

    fn inv(&self) -> &plank_game::inventory::player::PlayerInventory {
        &self.state.players[&ALEX].inventory().items
    }
}

fn stone(count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), count)
}

fn entry(slot: i8, id: &str, count: i32) -> Compound {
    let mut c = Compound::new();
    c.insert("Slot", Tag::Byte(slot));
    c.insert("id", Tag::String(id.into()));
    c.insert("count", Tag::Int(count));
    c
}

fn slots_of(packets: &[(i32, Bytes)]) -> Vec<ContainerSetSlot> {
    packets
        .iter()
        .filter(|(id, _)| *id == cb::CONTAINER_SET_SLOT)
        .map(|(_, body)| {
            let mut body: &[u8] = body;
            ContainerSetSlot::decode(&mut body).unwrap()
        })
        .collect()
}

#[test]
fn join_sends_window0_twice_with_the_off_hand() {
    let game = Game::new(None);
    let packets = game.take();
    let ids: Vec<i32> = packets.iter().map(|(id, _)| *id).collect();
    let center = ids
        .iter()
        .position(|id| *id == cb::SET_CHUNK_CACHE_CENTER)
        .unwrap();
    assert_eq!(
        ids[center + 1..center + 3],
        [cb::CONTAINER_SET_CONTENT, cb::CONTAINER_SET_SLOT]
    );
    // Paper's second send comes after the player's own join message and the tab list.
    let joined = ids.iter().position(|id| *id == cb::SYSTEM_CHAT).unwrap();
    let info = ids
        .iter()
        .position(|id| *id == cb::PLAYER_INFO_UPDATE)
        .unwrap();
    assert!(center + 2 < joined && joined < info, "{ids:?}");
    assert_eq!(
        ids[info + 1..info + 3],
        [cb::CONTAINER_SET_CONTENT, cb::CONTAINER_SET_SLOT]
    );
    let mut body: &[u8] = &packets[center + 1].1;
    let content = ContainerSetContent::decode(&mut body).unwrap();
    assert_eq!((content.container_id.0, content.state_id.0), (0, 1));
    assert_eq!(content.items.len(), 46);
    let state_ids: Vec<i32> = slots_of(&packets).iter().map(|s| s.state_id.0).collect();
    assert_eq!(state_ids, vec![2, 4]);
}

#[test]
fn stored_items_load_and_save_with_locked_entries_kept() {
    let mut broken = entry(7, "minecraft:stone", 2);
    let mut components = Compound::new();
    components.insert("minecraft:damage", Tag::String("x".into()));
    broken.insert("components", Tag::Compound(components));
    let stored = StoredPlayer {
        inventory: vec![entry(0, "minecraft:stone", 5), broken.clone()],
        ender_items: vec![entry(3, "minecraft:dirt", 1)],
        selected_slot: 2,
        ..StoredPlayer::default()
    };
    let mut game = Game::new(Some(stored));
    assert_eq!(game.inv().stack(0).unwrap(), stone(5));
    assert!(game.inv().is_locked(7));
    assert_eq!(game.inv().selected(), 2);
    game.state
        .handle(Inbound::Leave { connection: ALEX }, Instant::now());
    game.storage.complete_all();
    let save = game
        .storage
        .player(GameProfile::offline("Alex").id)
        .unwrap();
    let items = save.fields.items.unwrap();
    assert_eq!(items.inventory.len(), 2);
    assert_eq!(items.inventory[1], broken);
    assert_eq!(items.ender_items, vec![entry(3, "minecraft:dirt", 1)]);
    assert_eq!(items.equipment, None);
    assert_eq!(save.fields.selected_slot, 2);
}

#[test]
fn invalid_held_slot_kicks_and_the_same_slot_is_ignored() {
    let mut game = Game::new(None);
    game.take();
    game.packet(play::Serverbound::SetCarriedItem(SetCarriedItem {
        slot: 0,
    }));
    game.packet(play::Serverbound::SetCarriedItem(SetCarriedItem {
        slot: 4,
    }));
    assert_eq!(game.inv().selected(), 4);
    assert!(game.take().is_empty());
    game.packet(play::Serverbound::SetCarriedItem(SetCarriedItem {
        slot: 9,
    }));
    assert!(game.state.players[&ALEX].is_disconnected());
    let ids: Vec<i32> = game.take().iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![cb::DISCONNECT]);
}

fn creative_stone(slot: i16, count: i32) -> play::Serverbound {
    play::Serverbound::SetCreativeModeSlot(SetCreativeModeSlot {
        slot,
        stack: DelimitedStack::Item(DelimitedItem {
            item: i32::from(ItemId::from_name("minecraft:stone").unwrap().raw()),
            count,
            added: Vec::new(),
            removed: Vec::new(),
        }),
    })
}

#[test]
fn creative_slots_need_creative_mode_and_valid_stacks() {
    let mut game = Game::new(None);
    game.packet(creative_stone(36, 64));
    assert!(game.inv().stack(0).unwrap().is_empty());
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.take();
    game.packet(creative_stone(36, 64));
    assert_eq!(game.inv().stack(0).unwrap(), stone(64));
    // Not echoed.
    assert!(slots_of(&game.take()).is_empty());
    // Over the max stack size: ignored. Negative slot: a drop.
    game.packet(creative_stone(37, 65));
    assert!(game.inv().stack(1).unwrap().is_empty());
    // The drop spawns at once (the item entities' throttle); the spawn chunk is loaded first.
    for _ in 0..2 {
        game.state.tick(Instant::now());
        pump(&mut game.state, &game.storage, &game.channel);
    }
    game.packet(creative_stone(-1, 3));
    assert_eq!(game.state.item_count(), 1);
    // An undecodable component kicks.
    game.packet(play::Serverbound::SetCreativeModeSlot(
        SetCreativeModeSlot {
            slot: 36,
            stack: DelimitedStack::Item(DelimitedItem {
                item: 1,
                count: 1,
                added: vec![plank_protocol::types::DelimitedComponent {
                    component_type: 3,
                    value: Bytes::from_static(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]),
                }],
                removed: Vec::new(),
            }),
        },
    ));
    assert!(game.state.players[&ALEX].is_disconnected());
}

fn hashed(stack: &ItemStack) -> HashedStack {
    if stack.is_empty() {
        return HashedStack::EMPTY;
    }
    HashedStack(Some(HashedItem {
        item: i32::from(stack.item().raw()),
        count: stack.count(),
        added: Vec::new(),
        removed: Vec::new(),
    }))
}

fn click(
    slot: i16,
    state_id: i32,
    changed: &[(i16, ItemStack)],
    carried: &ItemStack,
) -> play::Serverbound {
    play::Serverbound::ContainerClick(ContainerClick {
        container_id: VarInt(0),
        state_id: VarInt(state_id),
        slot,
        button: 0,
        input: ClickType::Pickup,
        changed_slots: changed
            .iter()
            .map(|(slot, stack)| ChangedSlot {
                slot: *slot,
                stack: hashed(stack),
            })
            .collect(),
        carried: hashed(carried),
    })
}

#[test]
fn clicks_move_items_and_quitting_drops_the_carried_stack_before_the_save() {
    let stored = StoredPlayer {
        inventory: vec![entry(9, "minecraft:stone", 5)],
        ..StoredPlayer::default()
    };
    let mut game = Game::new(Some(stored));
    game.take();
    // Window 0 is at state 4 after the join.
    game.packet(click(9, 4, &[(9, ItemStack::EMPTY)], &stone(5)));
    game.packet(click(10, 4, &[(10, stone(5))], &ItemStack::EMPTY));
    assert_eq!(game.inv().stack(10).unwrap(), stone(5));
    // No slot update (the client predicted both); only the unlocks of the stone, which the
    // click's broadcast runs before its slot updates.
    assert!(game.take().iter().all(|(id, _)| *id == cb::RECIPE_BOOK_ADD));
    // A stale click gets the full content and the off-hand.
    game.packet(click(10, 1, &[(10, ItemStack::EMPTY)], &stone(5)));
    let ids: Vec<i32> = game.take().iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![cb::CONTAINER_SET_CONTENT, cb::CONTAINER_SET_SLOT]);
    // Quit with the stack on the cursor: dropped, not saved.
    game.state
        .handle(Inbound::Leave { connection: ALEX }, Instant::now());
    assert!(matches!(
        game.state.block_changes.context.events.events().last(),
        Some(WorldEvent::SpawnItem { stack, .. }) if *stack == stone(5)
    ));
    game.storage.complete_all();
    let save = game
        .storage
        .player(GameProfile::offline("Alex").id)
        .unwrap();
    assert!(save.fields.items.unwrap().inventory.is_empty());
}

#[test]
fn swapping_hands_resyncs_both_slots_next_tick() {
    let stored = StoredPlayer {
        inventory: vec![entry(0, "minecraft:stone", 5)],
        ..StoredPlayer::default()
    };
    let mut game = Game::new(Some(stored));
    let swap = play::Serverbound::PlayerAction(PlayerAction {
        action: PlayerActionKind::SwapItemWithOffhand,
        pos: BlockPos::new(0, 0, 0),
        face: 0,
        sequence: VarInt(0),
    });
    // Ignored before `player_loaded`.
    game.packet(swap.clone());
    assert_eq!(game.inv().stack(0).unwrap(), stone(5));
    game.packet(play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    game.packet(swap);
    assert_eq!(game.inv().stack(40).unwrap(), stone(5));
    game.take();
    game.state.tick(Instant::now());
    let slots: Vec<(i16, i32)> = slots_of(&game.take())
        .iter()
        .map(|s| (s.slot, s.state_id.0))
        .collect();
    assert_eq!(slots, vec![(36, 5), (45, 6)]);
}

#[test]
fn pick_block_selects_or_adds_the_clone_item() {
    let mut game = Game::new(None);
    // Load the chunks around the spawn.
    for _ in 0..3 {
        game.state.tick(Instant::now());
        pump(&mut game.state, &game.storage, &game.channel);
    }
    let wall_torch = plank_data::blocks::default_state("minecraft:wall_torch").unwrap();
    let pos = BlockPos::new(2, -60, 0);
    {
        let chunk = game
            .state
            .world
            .chunks
            .get_mut(pos.chunk())
            .expect("loaded");
        chunk.set_block(2, -60, 0, wall_torch);
    }
    let pick = play::Serverbound::PickItemFromBlock(PickItemFromBlock {
        pos,
        include_data: false,
    });
    // Survival without the item: nothing but the held slot.
    game.take();
    game.packet(pick.clone());
    assert!(game.inv().stack(0).unwrap().is_empty());
    let ids: Vec<i32> = game.take().iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![cb::SET_HELD_SLOT]);
    // Creative: a torch (the clone item of a wall torch) in the first empty hotbar slot.
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    game.take();
    game.packet(pick);
    let torch = ItemStack::of(ItemId::from_name("minecraft:torch").unwrap(), 1);
    assert_eq!(game.inv().stack(0).unwrap(), torch);
    let packets = game.take();
    assert_eq!(packets[0].0, cb::SET_HELD_SLOT);
    let slots = slots_of(&packets);
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].slot, 36);
}
