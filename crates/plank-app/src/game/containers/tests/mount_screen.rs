//! The mount screen works on the mount's own equipment: two viewers, shears, dispensers, the
//! mount's death and removal. The cases count the item in the mount, the inventories, the
//! carried stacks, the dispenser and on the ground: clicks move it and never change how many
//! there are, apart from the creative copy.

use plank_game::entity::mob::Mob;
use plank_game::entity::mob::kinds::abstract_horse::with_horse_mut;
use plank_game::entity::mob::species::Species;
use plank_game::entity::{EntityKind, RemovalReason};
use plank_game::inventory::player::CONTAINER_SIZE;
use plank_items::components::equippable::EquipmentSlot;
use plank_protocol::types::LpVec3;
use plank_types::{BlockPos, GameMode, Vec3};

use super::*;

const SADDLE: &str = "minecraft:saddle";
const ARMOR: &str = "minecraft:iron_horse_armor";
/// Menu slots of a screen without chest columns: saddle, armour, main inventory (9..35) and
/// the hotbar.
const SADDLE_SLOT: i16 = 0;
const ARMOR_SLOT: i16 = 1;
const FIRST_MAIN_SLOT: i16 = 2;
const LAST_HOTBAR_SLOT: i16 = 37;

fn mob_mut(game: &mut Game, id: i32) -> &mut Mob {
    match &mut game
        .state
        .block_changes
        .context
        .entities
        .get_mut(id)
        .unwrap()
        .kind
    {
        EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

fn worn(game: &mut Game, id: i32, slot: EquipmentSlot) -> ItemStack {
    mob_mut(game, id).mob.equipment.get(slot).clone()
}

fn put_on(game: &mut Game, id: i32, slot: EquipmentSlot, item: &str) {
    let mob = mob_mut(game, id);
    mob.mob.equipment.set(slot, stack(item, 1));
    mob.mob.drop_chances.set(slot, 2.0);
}

/// A tame mount of `name` that stands still in the block next to Alex.
fn tame_mount(game: &mut Game, name: &str) -> i32 {
    let base = game.base;
    let pos = Vec3::new(
        f64::from(base.x) + 0.5,
        f64::from(base.y),
        f64::from(base.z) + 0.5,
    );
    let id = add_mob(game, name, pos);
    let mob = mob_mut(game, id);
    mob.mob.no_ai = true;
    if let Some(nautilus) = mob.species.nautilus_base_mut() {
        nautilus.tame.tame = true;
    } else {
        with_horse_mut(mob, |horse| horse.tame.tame = true);
    }
    id
}

fn interact(game: &mut Game, connection: ConnectionId, target: i32, sneaking: bool) {
    game.packet(
        connection,
        play::Serverbound::Interact(play::Interact {
            entity_id: VarInt(target),
            hand: play::InteractionHand::MainHand,
            location: LpVec3(Vec3::new(0.0, 1.0, 0.0)),
            using_secondary_action: sneaking,
        }),
    );
}

/// A sneaking use: opens the screen of an unridden mount (or of any camel).
fn open_screen_of(game: &mut Game, connection: ConnectionId, id: i32) {
    interact(game, connection, id, true);
    assert!(game.open_id(connection).is_some(), "the screen opened");
}

fn in_stack(stack: &ItemStack, item: &str) -> i32 {
    if !stack.is_empty() && stack.item().name() == item {
        stack.count()
    } else {
        0
    }
}

/// How many of `item` exist: on the mount, with the players, on the ground.
fn total(game: &mut Game, mount: i32, item: &str) -> i32 {
    let mut count = 0;
    let store = &game.state.block_changes.context.entities;
    for entity in store.iter() {
        match &entity.kind {
            EntityKind::Item(dropped) => count += in_stack(dropped.stack(), item),
            EntityKind::Mob(mob) if entity.base.id == mount => {
                for slot in [EquipmentSlot::Saddle, EquipmentSlot::Body] {
                    count += in_stack(mob.mob.equipment.get(slot), item);
                }
            }
            _ => {}
        }
    }
    for player in game.state.players.values() {
        let inventory = player.inventory();
        for index in 0..CONTAINER_SIZE {
            if let Some(held) = inventory.items.stack(index) {
                count += in_stack(&held, item);
            }
        }
        if let Some(menu) = inventory.menus.open_menu() {
            count += in_stack(&menu.core.carried, item);
        }
    }
    for x in -2..=4 {
        let pos = BlockPos::new(game.base.x + x, game.base.y, game.base.z);
        count += in_dispenser(game, pos, item);
    }
    count
}

fn held(game: &Game, connection: ConnectionId, item: &str) -> i32 {
    let items = &game.state.players[&connection].inventory().items;
    (0..CONTAINER_SIZE)
        .filter_map(|index| items.stack(index))
        .map(|stack| in_stack(&stack, item))
        .sum()
}

/// How many of `item` the dispenser at `pos` holds, if there is one there.
fn in_dispenser(game: &Game, pos: BlockPos, item: &str) -> i32 {
    let Some(entity) = game.state.world.chunks.get(pos.chunk()).and_then(|chunk| {
        chunk
            .block_entities()
            .get(LocalPos::from_block(pos.x, pos.y, pos.z))
    }) else {
        return 0;
    };
    let Some(Tag::List(items)) = entity.nbt.get(ITEMS) else {
        return 0;
    };
    items
        .iter()
        .filter_map(|tag| match tag {
            Tag::Compound(entry) if entry.string("id") == Some(item) => entry.int("count"),
            _ => None,
        })
        .sum()
}

/// The ways a click on a worn slot takes its stack.
const TAKES: [(&str, i8, ClickType); 6] = [
    ("left click", 0, ClickType::Pickup),
    ("right click", 1, ClickType::Pickup),
    ("shift click", 0, ClickType::QuickMove),
    ("number key", 0, ClickType::Swap),
    ("off-hand key", 40, ClickType::Swap),
    ("drop key", 0, ClickType::Throw),
];

#[derive(Clone, Copy, Debug)]
enum Leave {
    Close,
    Disconnect,
}

fn leave(game: &mut Game, connection: ConnectionId, how: Leave) {
    match how {
        Leave::Close => game.close(connection),
        Leave::Disconnect => game
            .state
            .handle(Inbound::Leave { connection }, Instant::now()),
    }
}

/// The client says it has loaded: only then do its uses of entities count.
fn loaded(game: &mut Game, connection: ConnectionId) {
    game.packet(
        connection,
        play::Serverbound::PlayerLoaded(play::PlayerLoaded),
    );
}

fn new_game() -> Game {
    let mut game = Game::new();
    loaded(&mut game, ALEX);
    game
}

fn two_viewers(name: &str, mode: GameMode) -> (Game, i32) {
    let mut game = new_game();
    game.join(BOB, "Bob");
    loaded(&mut game, BOB);
    for connection in [ALEX, BOB] {
        game.state
            .players
            .get_mut(&connection)
            .unwrap()
            .change_game_mode(mode);
    }
    let mount = tame_mount(&mut game, name);
    (game, mount)
}

#[test]
fn two_viewers_share_the_worn_slot_after_a_take() {
    for mode in [GameMode::Survival, GameMode::Creative] {
        for how in [Leave::Close, Leave::Disconnect] {
            for (label, button, input) in TAKES {
                let case = format!("{mode:?} {how:?} {label}");
                let (mut game, horse) = two_viewers("minecraft:horse", mode);
                put_on(&mut game, horse, EquipmentSlot::Saddle, SADDLE);
                open_screen_of(&mut game, ALEX, horse);
                open_screen_of(&mut game, BOB, horse);
                game.click(BOB, SADDLE_SLOT, button, input);
                assert!(
                    worn(&mut game, horse, EquipmentSlot::Saddle).is_empty(),
                    "{case}"
                );
                assert_eq!(total(&mut game, horse, SADDLE), 1, "{case}");
                // Before the next tick, so Alex's client still shows the saddle.
                game.click(ALEX, SADDLE_SLOT, 0, ClickType::QuickMove);
                game.click(ALEX, SADDLE_SLOT, 0, ClickType::Pickup);
                game.click(ALEX, FIRST_MAIN_SLOT, 0, ClickType::Pickup);
                assert!(
                    worn(&mut game, horse, EquipmentSlot::Saddle).is_empty(),
                    "{case}"
                );
                assert_eq!(total(&mut game, horse, SADDLE), 1, "{case}");
                leave(&mut game, ALEX, how);
                game.ticks(2);
                // What Bob's inventory holds goes into Bob's saved data if Bob disconnects.
                let kept = held(&game, BOB, SADDLE);
                leave(&mut game, BOB, how);
                game.ticks(2);
                assert!(
                    worn(&mut game, horse, EquipmentSlot::Saddle).is_empty(),
                    "{case}"
                );
                let saved = if matches!(how, Leave::Close) { 0 } else { kept };
                assert_eq!(total(&mut game, horse, SADDLE) + saved, 1, "{case}");
            }
        }
    }
}

#[test]
fn two_viewers_share_the_worn_slot_after_a_put() {
    for (label, clicks) in [
        ("shift click", &[(29, 0, ClickType::QuickMove)][..]),
        (
            "pick up and place",
            &[(29, 0, ClickType::Pickup), (0, 0, ClickType::Pickup)],
        ),
        ("number key", &[(0, 0, ClickType::Swap)]),
        (
            "drag",
            &[
                (29, 0, ClickType::Pickup),
                (-999, 0, ClickType::QuickCraft),
                (0, 1, ClickType::QuickCraft),
                (-999, 2, ClickType::QuickCraft),
            ],
        ),
    ] {
        for how in [Leave::Close, Leave::Disconnect] {
            let case = format!("{how:?} {label}");
            let (mut game, horse) = two_viewers("minecraft:horse", GameMode::Survival);
            open_screen_of(&mut game, ALEX, horse);
            open_screen_of(&mut game, BOB, horse);
            // Hotbar slot 0 is menu slot 29.
            game.set_item(BOB, 0, stack(SADDLE, 1));
            for &(slot, button, input) in clicks {
                game.click(BOB, slot, button, input);
            }
            assert!(
                !worn(&mut game, horse, EquipmentSlot::Saddle).is_empty(),
                "{case}"
            );
            let mob = mob_mut(&mut game, horse);
            assert!(mob.mob.persistence_required, "{case}");
            assert!(
                mob.mob.drop_chances.get(EquipmentSlot::Saddle) > 1.0,
                "{case}"
            );
            game.click(ALEX, FIRST_MAIN_SLOT, 0, ClickType::Pickup);
            leave(&mut game, ALEX, how);
            game.ticks(2);
            assert!(
                !worn(&mut game, horse, EquipmentSlot::Saddle).is_empty(),
                "{case}"
            );
            assert_eq!(total(&mut game, horse, SADDLE), 1, "{case}");
        }
    }
}

#[test]
fn an_open_screen_shows_a_change_at_the_next_tick() {
    let (mut game, horse) = two_viewers("minecraft:horse", GameMode::Survival);
    put_on(&mut game, horse, EquipmentSlot::Body, ARMOR);
    open_screen_of(&mut game, ALEX, horse);
    open_screen_of(&mut game, BOB, horse);
    let window = game.open_id(ALEX).unwrap();
    game.ticks(1);
    game.take(ALEX);
    game.click(BOB, ARMOR_SLOT, 0, ClickType::QuickMove);
    game.ticks(1);
    let updates = decode::<ContainerSetSlot>(&game.take(ALEX), cb::CONTAINER_SET_SLOT);
    assert!(
        updates.iter().any(|update| update.container_id.0 == window
            && update.slot == ARMOR_SLOT
            && update.stack == encode_stack(&ItemStack::EMPTY)),
        "{updates:?}"
    );
}

/// Every mount with a screen shows its own equipment at each operation.
#[test]
fn every_mount_screen_follows_its_mount() {
    for (name, slot, item) in [
        ("minecraft:horse", EquipmentSlot::Body, ARMOR),
        ("minecraft:donkey", EquipmentSlot::Saddle, SADDLE),
        ("minecraft:mule", EquipmentSlot::Saddle, SADDLE),
        ("minecraft:skeleton_horse", EquipmentSlot::Saddle, SADDLE),
        ("minecraft:zombie_horse", EquipmentSlot::Saddle, SADDLE),
        (
            "minecraft:llama",
            EquipmentSlot::Body,
            "minecraft:red_carpet",
        ),
        (
            "minecraft:trader_llama",
            EquipmentSlot::Body,
            "minecraft:red_carpet",
        ),
        ("minecraft:camel", EquipmentSlot::Saddle, SADDLE),
        ("minecraft:camel_husk", EquipmentSlot::Saddle, SADDLE),
        ("minecraft:nautilus", EquipmentSlot::Saddle, SADDLE),
        ("minecraft:zombie_nautilus", EquipmentSlot::Saddle, SADDLE),
    ] {
        let mut game = new_game();
        let mount = tame_mount(&mut game, name);
        put_on(&mut game, mount, slot, item);
        open_screen_of(&mut game, ALEX, mount);
        // Taken off the mount by something else, to the player's last hotbar slot.
        let taken = mob_mut(&mut game, mount)
            .mob
            .equipment
            .set(slot, ItemStack::EMPTY);
        game.set_item(ALEX, 8, taken);
        game.click(ALEX, FIRST_MAIN_SLOT, 0, ClickType::Pickup);
        assert!(worn(&mut game, mount, slot).is_empty(), "{name}");
        // And put on again.
        put_on(&mut game, mount, slot, item);
        game.set_item(ALEX, 8, ItemStack::EMPTY);
        game.close(ALEX);
        assert!(!worn(&mut game, mount, slot).is_empty(), "{name}");
    }
}

#[test]
fn shears_take_the_saddle_while_the_screen_is_open() {
    for how in [Leave::Close, Leave::Disconnect] {
        let (mut game, horse) = two_viewers("minecraft:horse", GameMode::Survival);
        put_on(&mut game, horse, EquipmentSlot::Saddle, SADDLE);
        open_screen_of(&mut game, ALEX, horse);
        game.set_item(BOB, 0, stack("minecraft:shears", 1));
        interact(&mut game, BOB, horse, false);
        assert!(worn(&mut game, horse, EquipmentSlot::Saddle).is_empty());
        assert_eq!(total(&mut game, horse, SADDLE), 1);
        game.click(ALEX, SADDLE_SLOT, 0, ClickType::Pickup);
        game.click(ALEX, LAST_HOTBAR_SLOT, 0, ClickType::Pickup);
        leave(&mut game, ALEX, how);
        game.ticks(2);
        assert!(worn(&mut game, horse, EquipmentSlot::Saddle).is_empty());
        assert_eq!(total(&mut game, horse, SADDLE), 1, "{how:?}");
    }
}

/// A dispenser next to the mount holding `item`, powered once.
fn dispense_at_mount(game: &mut Game, item: &str) {
    let base = game.base;
    let dispenser = BlockPos::new(base.x + 1, base.y, base.z);
    game.place(
        dispenser,
        state_of("minecraft:dispenser", &[("facing", "west")]),
    );
    game.edit_nbt(dispenser, |nbt| {
        nbt.insert(ITEMS, items_list(&[(0, item, 1)]));
    });
    game.place(
        BlockPos::new(base.x + 2, base.y, base.z),
        state_of("minecraft:redstone_block", &[]),
    );
    game.ticks(6);
}

#[test]
fn a_dispenser_equips_the_mount_while_the_screen_is_open() {
    for how in [Leave::Close, Leave::Disconnect] {
        let mut game = new_game();
        let horse = tame_mount(&mut game, "minecraft:horse");
        open_screen_of(&mut game, ALEX, horse);
        dispense_at_mount(&mut game, SADDLE);
        assert!(!worn(&mut game, horse, EquipmentSlot::Saddle).is_empty());
        game.click(ALEX, FIRST_MAIN_SLOT, 0, ClickType::Pickup);
        leave(&mut game, ALEX, how);
        game.ticks(2);
        assert!(
            !worn(&mut game, horse, EquipmentSlot::Saddle).is_empty(),
            "{how:?}"
        );
        assert_eq!(total(&mut game, horse, SADDLE), 1, "{how:?}");
    }
}

/// A dispenser's shears take no worn equipment (`tryShearEntity`: leashes and shearable
/// entities), so nothing changes under the open screen.
#[test]
fn a_dispensers_shears_leave_the_saddle_on() {
    let mut game = new_game();
    let horse = tame_mount(&mut game, "minecraft:horse");
    put_on(&mut game, horse, EquipmentSlot::Saddle, SADDLE);
    open_screen_of(&mut game, ALEX, horse);
    dispense_at_mount(&mut game, "minecraft:shears");
    assert!(!worn(&mut game, horse, EquipmentSlot::Saddle).is_empty());
    game.click(ALEX, FIRST_MAIN_SLOT, 0, ClickType::Pickup);
    game.close(ALEX);
    game.ticks(2);
    assert!(!worn(&mut game, horse, EquipmentSlot::Saddle).is_empty());
    assert_eq!(total(&mut game, horse, SADDLE), 1);
}

/// A camel's screen opens for a second player while the first one rides it.
#[test]
fn a_ridden_camel_serves_both_viewers() {
    let (mut game, camel) = two_viewers("minecraft:camel", GameMode::Survival);
    put_on(&mut game, camel, EquipmentSlot::Saddle, SADDLE);
    mount(&mut game, ALEX, camel);
    open_inventory(&mut game, ALEX);
    open_screen_of(&mut game, BOB, camel);
    game.click(BOB, SADDLE_SLOT, 0, ClickType::QuickMove);
    game.close(ALEX);
    game.ticks(2);
    assert!(worn(&mut game, camel, EquipmentSlot::Saddle).is_empty());
    assert_eq!(total(&mut game, camel, SADDLE), 1);
}

/// `stillValid`: the screen closes, and later packets change nothing.
#[test]
fn the_screen_closes_when_the_mount_no_longer_serves_it() {
    fn dies(game: &mut Game, id: i32) {
        mob_mut(game, id).living.health = 0.0;
    }
    fn leaves_reach(game: &mut Game, id: i32) {
        let store = &mut game.state.block_changes.context.entities;
        store.get_mut(id).unwrap().base.pos.x += 30.0;
    }
    fn takes_a_chest(game: &mut Game, id: i32) {
        if let Species::Donkey(data) = &mut mob_mut(game, id).species {
            data.chest.chested = true;
        }
    }
    for (label, change) in [
        ("dead", dies as fn(&mut Game, i32)),
        ("out of reach", leaves_reach),
        ("new chest", takes_a_chest),
    ] {
        let mut game = new_game();
        let donkey = tame_mount(&mut game, "minecraft:donkey");
        put_on(&mut game, donkey, EquipmentSlot::Saddle, SADDLE);
        open_screen_of(&mut game, ALEX, donkey);
        let window = game.open_id(ALEX).unwrap();
        game.take(ALEX);
        change(&mut game, donkey);
        game.ticks(1);
        assert_eq!(game.open_id(ALEX), None, "{label}");
        let closed = ids(&game.take(ALEX));
        assert!(closed.contains(&cb::CONTAINER_CLOSE), "{label}");
        // A click for the closed window, still on its way from the client.
        game.packet(
            ALEX,
            play::Serverbound::ContainerClick(ContainerClick {
                container_id: VarInt(window),
                state_id: VarInt(0),
                slot: SADDLE_SLOT,
                button: 0,
                input: ClickType::QuickMove,
                changed_slots: Vec::new(),
                carried: HashedStack::EMPTY,
            }),
        );
        assert!(
            !worn(&mut game, donkey, EquipmentSlot::Saddle).is_empty(),
            "{label}"
        );
        let count = total(&mut game, donkey, SADDLE);
        assert_eq!(count, 1, "{label}");
    }
}

#[test]
fn a_removed_mount_closes_the_screen_and_nothing_is_written() {
    let mut game = new_game();
    let horse = tame_mount(&mut game, "minecraft:horse");
    put_on(&mut game, horse, EquipmentSlot::Saddle, SADDLE);
    open_screen_of(&mut game, ALEX, horse);
    game.state
        .block_changes
        .context
        .entities
        .remove(horse, RemovalReason::Discarded);
    game.click(ALEX, SADDLE_SLOT, 0, ClickType::QuickMove);
    game.ticks(1);
    assert_eq!(game.open_id(ALEX), None);
    assert_eq!(total(&mut game, horse, SADDLE), 0);
}

/// `UNLOADED_TO_CHUNK`: the mount leaves with its chunk.
#[test]
fn an_unloaded_mount_closes_the_screen() {
    let mut game = new_game();
    let horse = tame_mount(&mut game, "minecraft:horse");
    put_on(&mut game, horse, EquipmentSlot::Saddle, SADDLE);
    open_screen_of(&mut game, ALEX, horse);
    let unloaded = game
        .state
        .block_changes
        .context
        .entities
        .remove(horse, RemovalReason::UnloadedToChunk)
        .unwrap();
    game.click(ALEX, SADDLE_SLOT, 0, ClickType::QuickMove);
    game.ticks(1);
    assert_eq!(game.open_id(ALEX), None);
    assert_eq!(total(&mut game, horse, SADDLE), 0);
    let EntityKind::Mob(mob) = &unloaded.kind else {
        panic!("a mob");
    };
    assert!(!mob.mob.equipment.get(EquipmentSlot::Saddle).is_empty());
}

const CARPET: &str = "minecraft:red_carpet";

/// A llama wearing a carpet with the default drop chance, as a summoned one does.
fn carpeted_llama(game: &mut Game) -> i32 {
    let llama = tame_mount(game, "minecraft:llama");
    mob_mut(game, llama)
        .mob
        .equipment
        .set(EquipmentSlot::Body, stack(CARPET, 1));
    llama
}

/// `setTheItem` runs for every `set` of a stack: one equal to the worn one still becomes a
/// guaranteed drop of a persistent mob.
#[test]
fn putting_on_an_equal_stack_makes_it_a_guaranteed_drop() {
    for (label, clicks) in [
        ("number key", &[(1, 0, ClickType::Swap)][..]),
        (
            "drag",
            &[
                (29, 0, ClickType::Pickup),
                (-999, 0, ClickType::QuickCraft),
                (1, 1, ClickType::QuickCraft),
                (2, 1, ClickType::QuickCraft),
                (-999, 2, ClickType::QuickCraft),
            ],
        ),
    ] {
        let mut game = new_game();
        let llama = carpeted_llama(&mut game);
        open_screen_of(&mut game, ALEX, llama);
        let columns = i16::try_from(plank_game::entity::mob::kinds::horse::mount_columns(
            mob_mut(&mut game, llama),
        ))
        .unwrap();
        game.set_item(ALEX, 0, stack(CARPET, 2));
        for &(slot, button, input) in clicks {
            // The chest columns lie between the mount's slots and the player's.
            let slot = if slot > 1 { slot + 3 * columns } else { slot };
            game.click(ALEX, slot, button, input);
        }
        let mob = mob_mut(&mut game, llama);
        assert!(mob.mob.persistence_required, "{label}");
        assert!(
            mob.mob.drop_chances.get(EquipmentSlot::Body) > 1.0,
            "{label}"
        );
        game.close(ALEX);
        assert_eq!(total(&mut game, llama, CARPET), 3, "{label}");
    }
}

/// A double click collects the worn stack with the others (the carpet count stays two, now on
/// the cursor), and a middle click in creative mode copies the worn stack to the cursor
/// without taking it; the other viewer's screen follows.
#[test]
fn collecting_and_cloning_act_on_the_worn_stack() {
    for (mode, input, stays) in [
        (GameMode::Survival, ClickType::PickupAll, false),
        (GameMode::Creative, ClickType::Clone, true),
    ] {
        let (mut game, llama) = two_viewers("minecraft:llama", mode);
        mob_mut(&mut game, llama)
            .mob
            .equipment
            .set(EquipmentSlot::Body, stack(CARPET, 1));
        open_screen_of(&mut game, ALEX, llama);
        open_screen_of(&mut game, BOB, llama);
        let columns = i16::try_from(plank_game::entity::mob::kinds::horse::mount_columns(
            mob_mut(&mut game, llama),
        ))
        .unwrap();
        let hotbar = 29 + 3 * columns;
        if stays {
            game.click(BOB, ARMOR_SLOT, 2, input);
        } else {
            game.set_item(BOB, 0, stack(CARPET, 1));
            game.click(BOB, hotbar, 0, ClickType::Pickup);
            game.click(BOB, hotbar, 0, input);
        }
        let cursor = game.state.players[&BOB]
            .inventory()
            .menus
            .open_menu()
            .unwrap()
            .core
            .carried
            .clone();
        let copy = stack(CARPET, stack(CARPET, 1).max_stack_size());
        assert_eq!(
            cursor,
            if stays { copy } else { stack(CARPET, 2) },
            "{mode:?}"
        );
        assert_eq!(
            worn(&mut game, llama, EquipmentSlot::Body).is_empty(),
            !stays,
            "{mode:?}"
        );
        // Alex's screen showed the carpet before; the click finds what is worn now.
        game.click(ALEX, ARMOR_SLOT, 0, ClickType::QuickMove);
        assert!(
            worn(&mut game, llama, EquipmentSlot::Body).is_empty(),
            "{mode:?}"
        );
        assert_eq!(held(&game, ALEX, CARPET), i32::from(stays), "{mode:?}");
        if !stays {
            assert_eq!(total(&mut game, llama, CARPET), 2, "{mode:?}");
        }
    }
}

/// Whether the distance rule leaves the mount `id` in the world while its player is far away.
fn stays_when_left(game: &mut Game, id: i32) -> bool {
    let store = &mut game.state.block_changes.context.entities;
    store.get_mut(id).unwrap().base.pos.x += 200.0;
    {
        let (mut world, _players) = game.state.entity_phase_parts();
        plank_game::entity::mob::despawn::check_despawn(&mut world, id);
    }
    let store = &game.state.block_changes.context.entities;
    store.get(id).is_some_and(|e| e.base.removal.is_none())
}

/// Any use of these mounts keeps them for good, also a use that only ties or unties a lead:
/// brought home on a lead and untied there, they are still there when the player returns.
#[test]
fn undead_mounts_and_nautiluses_led_home_stay_after_the_lead_is_off() {
    let mut lost = Vec::new();
    for name in ["zombie_horse", "camel_husk", "nautilus", "zombie_nautilus"] {
        let mut game = new_game();
        let base = game.base;
        let pos = Vec3::new(
            f64::from(base.x) + 0.5,
            f64::from(base.y),
            f64::from(base.z) + 0.5,
        );
        let wild = add_mob(&mut game, &format!("minecraft:{name}"), pos);
        assert!(!stays_when_left(&mut game, wild), "a wild {name} goes away");
        let led = add_mob(&mut game, &format!("minecraft:{name}"), pos);
        mob_mut(&mut game, led).mob.no_ai = true;
        let player = game.state.players.get_mut(&ALEX).unwrap();
        player.change_game_mode(GameMode::Survival);
        player
            .inventory_mut()
            .items
            .set_main_hand(stack("minecraft:lead", 1));
        interact(&mut game, ALEX, led, false);
        assert!(mob_mut(&mut game, led).mob.leash.is_some(), "{name} is led");
        interact(&mut game, ALEX, led, false);
        assert!(
            mob_mut(&mut game, led).mob.leash.is_none(),
            "{name} is free"
        );
        if !stays_when_left(&mut game, led) {
            lost.push(name);
        }
    }
    assert!(
        lost.is_empty(),
        "gone after the lead was taken off: {lost:?}"
    );
}

/// A sneaking use, which may only open the screen, keeps these mounts too; a spectator's
/// does not. The mark is saved and read back.
#[test]
fn a_sneaking_use_keeps_these_mounts_and_a_spectators_does_not() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut wrong = Vec::new();
            for name in ["zombie_horse", "camel_husk", "nautilus", "zombie_nautilus"] {
                for spectator in [false, true] {
                    let mut game = new_game();
                    let base = game.base;
                    let pos = Vec3::new(
                        f64::from(base.x) + 0.5,
                        f64::from(base.y),
                        f64::from(base.z) + 0.5,
                    );
                    let id = add_mob(&mut game, &format!("minecraft:{name}"), pos);
                    mob_mut(&mut game, id).mob.no_ai = true;
                    let player = game.state.players.get_mut(&ALEX).unwrap();
                    player.change_game_mode(if spectator {
                        GameMode::Spectator
                    } else {
                        GameMode::Survival
                    });
                    interact(&mut game, ALEX, id, true);
                    if !spectator {
                        let entity = game.state.block_changes.context.entities.get(id).unwrap();
                        let saved = plank_game::entity::nbt::encode(entity).unwrap();
                        assert_eq!(saved.boolean("PersistenceRequired"), Some(true), "{name}");
                        let plank_game::entity::nbt::Decoded::Record(loaded) =
                            plank_game::entity::nbt::decode(&saved)
                        else {
                            panic!("{name}: not loaded");
                        };
                        let EntityKind::Mob(loaded) = &loaded.kind else {
                            panic!("{name}: not a mob");
                        };
                        assert!(loaded.mob.persistence_required, "{name}");
                    }
                    // The distance rule counts no spectator, so for one the mark itself is read.
                    let kept = if spectator {
                        mob_mut(&mut game, id).mob.persistence_required
                    } else {
                        stays_when_left(&mut game, id)
                    };
                    if kept == spectator {
                        wrong.push((name, spectator));
                    }
                }
            }
            assert!(wrong.is_empty(), "(mount, spectator): {wrong:?}");
        });
    }
}

/// A use that the name tag and spawn egg rule takes (an egg of the mount's own kind makes a
/// young one) keeps the mount too.
#[test]
fn a_spawn_egg_use_keeps_these_mounts() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let mut lost = Vec::new();
            for name in ["zombie_horse", "camel_husk", "nautilus", "zombie_nautilus"] {
                let mut game = new_game();
                let base = game.base;
                let pos = Vec3::new(
                    f64::from(base.x) + 0.5,
                    f64::from(base.y),
                    f64::from(base.z) + 0.5,
                );
                let id = add_mob(&mut game, &format!("minecraft:{name}"), pos);
                mob_mut(&mut game, id).mob.no_ai = true;
                let player = game.state.players.get_mut(&ALEX).unwrap();
                player.change_game_mode(GameMode::Survival);
                player
                    .inventory_mut()
                    .items
                    .set_main_hand(stack(&format!("minecraft:{name}_spawn_egg"), 1));
                interact(&mut game, ALEX, id, false);
                if !stays_when_left(&mut game, id) {
                    lost.push(name);
                }
            }
            assert!(
                lost.is_empty(),
                "gone after an egg was used on it: {lost:?}"
            );
        });
    }
}
