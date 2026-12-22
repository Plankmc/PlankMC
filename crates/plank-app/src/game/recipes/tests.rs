//! Recipes through the game loop: the join packets in spike S7's order, Paper's golden
//! bodies, unlocks, `place_recipe` limits, crafting tables and the save.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_game::recipe::manager;
use plank_game::world::BlockWorld;
use plank_items::{ItemId, ItemSlot, ItemStack};
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::recipe::recipe_book_flags;
use plank_protocol::packets::play::{
    self, PlaceGhostRecipe, PlaceRecipe, RecipeBookAdd, RecipeBookRemove, UpdateRecipes,
};
use plank_protocol::types::VarInt;
use plank_protocol::{Decode, Encode};
use plank_types::{BlockPos, Difficulty, GameProfile};
use sha2::{Digest, Sha256};

use super::{body, wire_entry};
use crate::game::tests::{Channel, Recorder, pump, state_with};
use crate::game::{Inbound, ServerState};

const ALEX: u64 = 1;

fn fixture(name: &str) -> Vec<u8> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["..", "..", "tests", "fixtures", "26.3", "m7", name]);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn recipe(name: &str) -> u16 {
    manager().by_id(&format!("minecraft:{name}")).expect(name)
}

/// The canonical packet body translated to the 26.3 session wire (the fixture captures).
fn to_26_3(canonical_id: i32, body: &[u8]) -> Vec<u8> {
    crate::install_protocol_hooks();
    let mut full = Vec::new();
    VarInt(canonical_id).encode(&mut full).unwrap();
    full.extend_from_slice(body);
    let adapter = plank_protocol::version::VersionAdapter::explicit(
        plank_data::GameVersion::V26_4,
        plank_data::GameVersion::V26_3,
    );
    let translated = adapter
        .clientbound(plank_protocol::State::Play, &full)
        .unwrap();
    let (_, body) = plank_protocol::frame::split_packet_id(&translated).unwrap();
    body.to_vec()
}

/// A 26.3 body decoded into its canonical packet and translated to canonical ids.
fn from_26_3<P: Decode + plank_protocol::version::VersionTranslate>(body: &[u8]) -> P {
    crate::install_protocol_hooks();
    let mut packet = P::decode(&mut &body[..]).unwrap();
    let adapter = plank_protocol::version::VersionAdapter::explicit(
        plank_data::GameVersion::V26_4,
        plank_data::GameVersion::V26_3,
    );
    packet.translate(&adapter.ids_to_canonical()).unwrap();
    packet
}

struct Game {
    state: ServerState,
    storage: Arc<plank_ports::testing::MemoryStorage>,
    channel: Channel,
    client: Recorder,
}

impl Game {
    fn new() -> Self {
        plank_mojang::testing::install_registries().expect("official server jar");
        let info = WorldInfo::transient(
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
        );
        let (mut state, storage, channel) = state_with(2, |_| {}, info);
        let client = Recorder::default();
        state.handle(
            Inbound::Join(JoinRequest {
                connection: ALEX,
                profile: GameProfile::offline("Alex"),
                client_info: None,
                latency_ms: 0,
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

    fn tick(&mut self) {
        self.state.tick(Instant::now());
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
}

fn of<T: Decode>(packets: &[(i32, Bytes)], id: i32) -> Vec<T> {
    packets
        .iter()
        .filter(|(i, _)| *i == id)
        .map(|(_, body)| T::decode(&mut &body[..]).unwrap())
        .collect()
}

#[test]
fn join_packets_follow_spike_s7() {
    let mut game = Game::new();
    let packets = game.take();
    let position = |id: i32| packets.iter().position(|(i, _)| *i == id).unwrap();
    // `set_held_slot`, `update_recipes`, the op level, then the book.
    assert!(position(cb::SET_HELD_SLOT) < position(cb::UPDATE_RECIPES));
    assert!(position(cb::UPDATE_RECIPES) < position(cb::ENTITY_EVENT));
    assert!(position(cb::ENTITY_EVENT) < position(cb::RECIPE_BOOK_SETTINGS));
    assert_eq!(
        position(cb::RECIPE_BOOK_SETTINGS) + 1,
        position(cb::RECIPE_BOOK_ADD)
    );
    let settings_body = &packets[position(cb::RECIPE_BOOK_SETTINGS)].1;
    assert_eq!(&settings_body[..], &fixture("recipe_book_settings.bin")[..]);
    let add_body = &packets[position(cb::RECIPE_BOOK_ADD)].1;
    assert_eq!(
        to_26_3(cb::RECIPE_BOOK_ADD, add_body),
        fixture("recipe_book_add.join.bin")
    );
    // The first tick unlocks the crafting table, highlighted without a toast.
    game.tick();
    let packets = game.take();
    let adds: Vec<&Bytes> = packets
        .iter()
        .filter(|(i, _)| *i == cb::RECIPE_BOOK_ADD)
        .map(|(_, b)| b)
        .collect();
    assert_eq!(adds.len(), 1);
    assert_eq!(
        to_26_3(cb::RECIPE_BOOK_ADD, &adds[0][..]),
        fixture("recipe_book_add.crafting_table.bin")
    );
    game.tick();
    assert!(game.take().iter().all(|(i, _)| *i != cb::RECIPE_BOOK_ADD));
}

#[test]
fn update_recipes_matches_paper() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut encoded: &[u8] = super::update_recipes_packet();
    assert_eq!(VarInt::decode(&mut encoded).unwrap().0, cb::UPDATE_RECIPES);
    let ours = UpdateRecipes::decode(&mut encoded).unwrap();
    let paper: UpdateRecipes = from_26_3(&fixture("update_recipes.bin"));
    let sets = |p: &UpdateRecipes| {
        p.property_sets
            .iter()
            .map(|s| {
                let mut items: Vec<i32> = s.items.iter().map(|v| v.0).collect();
                items.sort_unstable();
                (s.key.to_string(), items)
            })
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(sets(&ours), sets(&paper));
    assert_eq!(ours.stonecutter, paper.stonecutter);
}

/// The encoded `update_recipes` packet of each release through one digest. The expected
/// digests were taken from the packets built on the recipe tables that were committed
/// before the recipes were read from the server jar.
#[test]
fn update_recipes_keeps_the_bytes_of_the_former_tables() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for (version, expected) in [
        (
            plank_data::GameVersion::V26_3,
            "58a99e932e8236512c64995eb959ed883e8fdda537b12b0fa8f95dd65479c55c",
        ),
        (
            plank_data::GameVersion::V26_4,
            "bc250330b450927b95091d5e7812ca05eb46e900148ed896886d087707f87b1c",
        ),
    ] {
        let packet =
            plank_data::game_data::with_version(version, || super::update_recipes_packet().clone());
        assert_eq!(
            format!("{:x}", Sha256::digest(&packet)),
            expected,
            "{version}"
        );
    }
}

#[test]
fn award_take_and_ghost_bodies_match_paper() {
    let mut game = Game::new();
    game.tick();
    game.take();
    let player = game.state.players.get_mut(&ALEX).unwrap();
    assert_eq!(super::award(player, &[recipe("stick")], true), 1);
    let packets = game.take();
    let add = packets
        .iter()
        .find(|(i, _)| *i == cb::RECIPE_BOOK_ADD)
        .unwrap();
    assert_eq!(
        to_26_3(cb::RECIPE_BOOK_ADD, &add.1[..]),
        fixture("recipe_book_add.stick.bin")
    );
    let entry = wire_entry(1421).unwrap();
    let ghost = body(&PlaceGhostRecipe {
        container_id: VarInt(4),
        display: entry.display.clone(),
    });
    assert_eq!(
        to_26_3(cb::PLACE_GHOST_RECIPE, &ghost),
        fixture("place_ghost_recipe.stick.bin")
    );
    let player = game.state.players.get_mut(&ALEX).unwrap();
    assert_eq!(super::take(player, &[recipe("stick")]), 1);
    let removes: Vec<RecipeBookRemove> = of(&game.take(), cb::RECIPE_BOOK_REMOVE);
    assert_eq!(
        to_26_3(cb::RECIPE_BOOK_REMOVE, &body(&removes[0])),
        fixture("recipe_book_remove.bin")
    );
}

#[test]
fn inventory_changes_unlock_recipes() {
    let mut game = Game::new();
    game.tick();
    game.take();
    let log = ItemStack::of(ItemId::from_name("minecraft:oak_log").unwrap(), 1);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(3, log);
    game.tick();
    let adds: Vec<RecipeBookAdd> = of(&game.take(), cb::RECIPE_BOOK_ADD);
    let planks = manager().displays_of(recipe("oak_planks"))[0].id;
    let unlocked = adds
        .iter()
        .find(|a| {
            a.entries
                .iter()
                .any(|e| e.contents.id.0 == i32::try_from(planks).unwrap())
        })
        .expect("oak planks unlocked");
    assert!(!unlocked.replace);
    assert_eq!(
        unlocked.entries[0].flags,
        recipe_book_flags::NOTIFICATION | recipe_book_flags::HIGHLIGHT
    );
    // One packet per recipe, nothing more on the next tick.
    assert!(adds.iter().all(|a| a.entries.len() == 1));
    game.tick();
    assert!(game.take().iter().all(|(i, _)| *i != cb::RECIPE_BOOK_ADD));
}

#[test]
fn a_taken_recipe_is_not_unlocked_again() {
    let mut game = Game::new();
    game.tick();
    let player = game.state.players.get_mut(&ALEX).unwrap();
    super::award(player, &[recipe("oak_planks")], true);
    super::take(player, &[recipe("oak_planks"), recipe("crafting_table")]);
    game.take();
    // The recipes' unlock advancements are done: neither a log (`has_logs`) nor the later
    // ticks (`tick`, the crafting table) unlock them again.
    let log = ItemStack::of(ItemId::from_name("minecraft:oak_log").unwrap(), 1);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(3, log);
    game.tick();
    game.tick();
    let adds: Vec<RecipeBookAdd> = of(&game.take(), cb::RECIPE_BOOK_ADD);
    let taken: Vec<i32> = [recipe("oak_planks"), recipe("crafting_table")]
        .iter()
        .flat_map(|&r| manager().displays_of(r))
        .map(|d| i32::try_from(d.id).unwrap())
        .collect();
    assert!(
        adds.iter()
            .flat_map(|a| &a.entries)
            .all(|e| !taken.contains(&e.contents.id.0)),
        "{adds:?}"
    );
    // Other recipes of the log still unlock.
    assert!(!adds.is_empty());
    // `/recipe give` still works.
    let player = game.state.players.get_mut(&ALEX).unwrap();
    assert_eq!(super::award(player, &[recipe("oak_planks")], true), 1);
}

#[test]
fn place_recipe_is_dropped_from_the_20th_packet_in_4_seconds() {
    let mut game = Game::new();
    game.tick();
    let player = game.state.players.get_mut(&ALEX).unwrap();
    super::award(player, &[recipe("stick")], true);
    game.take();
    for _ in 0..25 {
        game.packet(play::Serverbound::PlaceRecipe(PlaceRecipe {
            container_id: VarInt(0),
            recipe: VarInt(1421),
            use_max_items: false,
        }));
    }
    // Nothing to place: each accepted packet answers with a ghost recipe.
    let ghosts: Vec<PlaceGhostRecipe> = of(&game.take(), cb::PLACE_GHOST_RECIPE);
    assert_eq!(ghosts.len(), 19);
    assert!(!game.state.players[&ALEX].is_disconnected());
    // An unknown recipe is ignored.
    game.packet(play::Serverbound::PlaceRecipe(PlaceRecipe {
        container_id: VarInt(0),
        recipe: VarInt(9999),
        use_max_items: false,
    }));
}

#[test]
fn crafting_table_opens_and_closes_when_invalid() {
    let mut game = Game::new();
    game.take();
    super::open_crafting_table(&mut game.state, ALEX, BlockPos::new(1, -60, 1));
    let packets = game.take();
    let screens: Vec<play::OpenScreen> = of(&packets, cb::OPEN_SCREEN);
    assert_eq!(screens.len(), 1);
    assert_eq!(
        Some(screens[0].menu_type.0),
        plank_game::menu::crafting::crafting_menu_type()
    );
    let menu = game.state.players[&ALEX]
        .inventory()
        .menus
        .open_menu()
        .unwrap();
    assert_eq!(menu.container_id(), screens[0].container_id.0);
    // `CraftingTableBlock.useWithoutItem` counts the interaction after the menu.
    assert_eq!(
        game.state.players[&ALEX]
            .stats()
            .get(&plank_game::stat::StatKey::custom(
                plank_game::award::stat::INTERACT_WITH_CRAFTING_TABLE
            )),
        1
    );
    // The test world has no crafting table at that position: `stillValid` fails.
    assert!(!super::crafting_table_still_valid(&game.state, ALEX));
    game.tick();
    let packets = game.take();
    assert!(packets.iter().any(|(i, _)| *i == cb::CONTAINER_CLOSE));
    assert!(
        game.state.players[&ALEX]
            .inventory()
            .menus
            .open_menu()
            .is_none()
    );
}

#[test]
fn the_save_owns_the_recipe_book() {
    let mut game = Game::new();
    game.tick();
    let save = game.state.players[&ALEX].save_request(None).unwrap();
    let book = save.fields.recipe_book.unwrap();
    let recipes = book.list("recipes").unwrap();
    assert_eq!(
        recipes,
        [plank_nbt::Tag::String("minecraft:crafting_table".into())]
    );
}

/// A pickup click on window 0 with no predicted changes (the server applies it and corrects
/// the client).
fn pickup(game: &mut Game, slot: i16, button: i8) {
    let menu = game.state.players[&ALEX].inventory().menus.container_menu();
    let packet = play::ContainerClick {
        container_id: VarInt(menu.container_id()),
        state_id: VarInt(menu.core.state_id()),
        slot,
        button,
        input: play::inventory::ClickType::Pickup,
        changed_slots: Vec::new(),
        carried: plank_protocol::types::HashedStack::EMPTY,
    };
    game.packet(play::Serverbound::ContainerClick(packet));
}

#[test]
fn crafting_awards_go_out_with_the_click_before_its_slot_updates() {
    let mut game = Game::new();
    // No tick yet: holding a log has unlocked nothing.
    let log = ItemStack::of(ItemId::from_name("minecraft:oak_log").unwrap(), 1);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, log);
    // The log into the 2x2 grid (window 0: slot 36 is the first hotbar slot).
    pickup(&mut game, 36, 0);
    pickup(&mut game, 1, 0);
    game.take();
    // Taking the planks awards their recipe at once (`ResultSlot.onTake`), before the click's
    // own slot updates.
    pickup(&mut game, 0, 0);
    let packets = game.take();
    assert_eq!(packets[0].0, cb::RECIPE_BOOK_ADD, "{packets:?}");
    let add: Vec<RecipeBookAdd> = of(&packets, cb::RECIPE_BOOK_ADD);
    let planks = manager().displays_of(recipe("oak_planks"))[0].id;
    assert_eq!(add.len(), 1);
    assert_eq!(
        add[0].entries[0].contents.id.0,
        i32::try_from(planks).unwrap()
    );
    assert!(!add[0].replace);
    assert!(
        packets[1..]
            .iter()
            .any(|(id, _)| *id == cb::CONTAINER_SET_CONTENT || *id == cb::CONTAINER_SET_SLOT)
    );
    // The tick has nothing left to send for it.
    game.tick();
    let later: Vec<RecipeBookAdd> = of(&game.take(), cb::RECIPE_BOOK_ADD);
    assert!(
        later.iter().all(|a| a
            .entries
            .iter()
            .all(|e| e.contents.id.0 != i32::try_from(planks).unwrap())),
        "{later:?}"
    );
}

/// The `minecraft:crafted` statistic grows by the number of items taken, not by one per
/// take (`ResultSlot.checkTakeAchievements` with the take's count).
#[test]
fn crafted_statistic_counts_the_items_taken() {
    let mut game = Game::new();
    let log = ItemStack::of(ItemId::from_name("minecraft:oak_log").unwrap(), 1);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, log);
    pickup(&mut game, 36, 0);
    pickup(&mut game, 1, 0);
    pickup(&mut game, 0, 0);
    let key =
        plank_game::stat::StatKey::new(plank_game::stat::StatKind::Crafted, "minecraft:oak_planks");
    assert_eq!(game.state.players[&ALEX].stats().get(&key), 4);
}

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(
        ItemId::from_name(&format!("minecraft:{name}")).unwrap(),
        count,
    )
}

/// Ticks with the storage channel pumped, so the spawn chunks load.
fn ticks(game: &mut Game, count: usize) {
    for _ in 0..count {
        game.tick();
        pump(&mut game.state, &game.storage, &game.channel);
    }
}

/// A survival player at spawn, with a crafting table next to him, in game.
fn survival_game() -> Game {
    let mut game = Game::new();
    ticks(&mut game, 8);
    game.packet(play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    game.state.console_command("gamemode survival Alex");
    let table = BlockPos::new(1, -60, 0);
    let state_id = plank_data::blocks::default_state("minecraft:crafting_table").unwrap();
    assert!(game.state.level_blocks().set_block_default(
        table,
        state_id,
        plank_game::world::flags::UpdateFlags::ALL,
    ));
    game
}

/// The stacks of the item entities in the world.
fn dropped(game: &Game) -> Vec<ItemStack> {
    game.state
        .item_snapshot()
        .into_iter()
        .map(|(stack, _, _)| stack)
        .collect()
}

/// Death with a crafting table open (Paper's `closeContainer` at `die`): the carried stack
/// and the grid's items are dropped at the death spot, not put back into the inventory the
/// death has just emptied (which the respawn would then clear, losing them).
#[test]
fn dying_with_a_crafting_table_open_drops_the_cursor_and_the_grid() {
    let mut game = survival_game();
    let pos = BlockPos::new(1, -60, 0);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, stack("dirt", 5));
    super::open_crafting_table(&mut game.state, ALEX, pos);
    let player = game.state.players.get_mut(&ALEX).unwrap();
    let menu = player.inventory_mut().menus.open_menu_mut().unwrap();
    menu.local[0] = ItemSlot::from_stack(stack("oak_log", 3));
    menu.core.carried = stack("diamond", 7);
    game.state.console_command("kill Alex");
    ticks(&mut game, 3);
    assert!(game.state.players[&ALEX].is_dead());
    let stacks = dropped(&game);
    for want in [stack("dirt", 5), stack("oak_log", 3), stack("diamond", 7)] {
        assert!(stacks.contains(&want), "missing {want:?} in {stacks:?}");
    }
}

/// At death the inventory's drops reach the viewers before the open container's
/// `container_close`: Paper drops the death loot inside its death event, and only then
/// closes the container (whose own contents drop after the close packet). The menu's
/// items still drop, as [`dying_with_a_crafting_table_open_drops_the_cursor_and_the_grid`]
/// checks.
#[test]
fn dying_drops_the_inventory_before_closing_the_open_container() {
    let mut game = survival_game();
    let pos = BlockPos::new(1, -60, 0);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, stack("dirt", 5));
    super::open_crafting_table(&mut game.state, ALEX, pos);
    let player = game.state.players.get_mut(&ALEX).unwrap();
    let menu = player.inventory_mut().menus.open_menu_mut().unwrap();
    menu.local[0] = ItemSlot::from_stack(stack("oak_log", 3));
    menu.core.carried = stack("diamond", 7);
    let _ = game.take();
    game.state.console_command("kill Alex");
    ticks(&mut game, 3);
    assert!(game.state.players[&ALEX].is_dead());
    let packets = game.take();
    let first = |id: i32| packets.iter().position(|(p, _)| *p == id);
    let (Some(spawn), Some(close)) = (first(cb::ADD_ENTITY), first(cb::CONTAINER_CLOSE)) else {
        panic!("death sent no drop spawn or no container close: {packets:?}");
    };
    assert!(
        spawn < close,
        "the first drop spawn ({spawn}) must precede the container close ({close})"
    );
}

/// With `keep_inventory` the carried stack and the grid still drop (Paper drops a dead
/// player's menu contents instead of placing them back), while the inventory itself stays.
#[test]
fn dying_keep_inventory_still_drops_the_cursor_and_the_grid() {
    let mut game = survival_game();
    game.state.console_command("gamerule keep_inventory true");
    let pos = BlockPos::new(1, -60, 0);
    super::open_crafting_table(&mut game.state, ALEX, pos);
    let player = game.state.players.get_mut(&ALEX).unwrap();
    let menu = player.inventory_mut().menus.open_menu_mut().unwrap();
    menu.local[0] = ItemSlot::from_stack(stack("oak_log", 3));
    menu.core.carried = stack("diamond", 7);
    game.state.console_command("kill Alex");
    ticks(&mut game, 3);
    assert!(game.state.players[&ALEX].is_dead());
    let stacks = dropped(&game);
    for want in [stack("oak_log", 3), stack("diamond", 7)] {
        assert!(stacks.contains(&want), "missing {want:?} in {stacks:?}");
    }
}

/// The same for window 0 alone: the 2x2 grid and the carried stack drop at death, as the
/// inventory menu's `removed` does for a player who is gone.
#[test]
fn dying_with_only_window0_open_drops_the_grid_and_the_carried() {
    let mut game = survival_game();
    let player = game.state.players.get_mut(&ALEX).unwrap();
    player.inventory_mut().items.set_stack(0, stack("dirt", 5));
    let menu = &mut player.inventory_mut().menus.inventory;
    menu.local[0] = ItemSlot::from_stack(stack("oak_log", 3));
    menu.core.carried = stack("diamond", 7);
    game.state.console_command("kill Alex");
    ticks(&mut game, 3);
    assert!(game.state.players[&ALEX].is_dead());
    let stacks = dropped(&game);
    for want in [stack("dirt", 5), stack("oak_log", 3), stack("diamond", 7)] {
        assert!(stacks.contains(&want), "missing {want:?} in {stacks:?}");
    }
}
