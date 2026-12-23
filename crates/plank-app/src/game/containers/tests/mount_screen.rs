//! The mount screen over the mount's live equipment: two viewers, shears, dispensers, the
//! mount's death and removal. Every case counts the item in the mount, the inventories, the
//! carried stacks, the dispenser and on the ground.

use plank_game::entity::mob::Mob;
use plank_game::entity::mob::kinds::abstract_horse::with_horse_mut;
use plank_game::entity::mob::species::Species;
use plank_game::entity::{EntityKind, RemovalReason};
use plank_game::inventory::player::CONTAINER_SIZE;
use plank_items::components::equippable::EquipmentSlot;
use plank_protocol::types::LpVec3;
use plank_types::{GameMode, Vec3};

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
    count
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
fn a_stack_one_viewer_takes_is_gone_for_the_other() {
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
                leave(&mut game, BOB, how);
                game.ticks(2);
                assert!(
                    worn(&mut game, horse, EquipmentSlot::Saddle).is_empty(),
                    "{case}"
                );
                // A player who left keeps the stack in their saved inventory.
                if matches!(how, Leave::Close) {
                    assert_eq!(total(&mut game, horse, SADDLE), 1, "{case}");
                }
            }
        }
    }
}

#[test]
fn a_stack_one_viewer_puts_on_stays_on_for_the_other() {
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
        game.take(ALEX);
        change(&mut game, donkey);
        game.ticks(1);
        assert_eq!(game.open_id(ALEX), None, "{label}");
        let closed = ids(&game.take(ALEX));
        assert!(closed.contains(&cb::CONTAINER_CLOSE), "{label}");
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
