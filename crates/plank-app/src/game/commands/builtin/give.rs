//! `/give <targets> <item> [<count>]` (level 2; vanilla `GiveCommand`), and the inventory seam
//! `/give` and `/clear` use ([`CommandInventory`]).
//!
//! The item is built once with count 1 (`arguments.item.overstacked` / `malformed` from the
//! argument); more than 100 stacks' worth fails with `commands.give.failed.toomanyitems`
//! (the limit, the item's display name). Each target receives the count in stacks of at most
//! the item's max stack size: a stack that fits completely plays the pickup sound (volume 0.2,
//! vanilla's random pitch) at the player for everyone and sends the inventory changes; what
//! does not fit is dropped at the player's hand height with the item drop motion and no pickup
//! delay. The feedback, broadcast to ops, is `commands.give.success.single` (count, item,
//! player) or `.multiple` (count, item, number of players); the result is the number of
//! players.
//!
//! A dropped remainder can only be picked up by its target player (`setTarget`, saved as
//! `Owner`).
//!
//! Difference from vanilla: the fake item vanilla spawns for the pickup animation of a stack
//! that fit is not spawned.

use plank_brigadier::arguments::integer_min;
use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_game::world::events::{SoundSource, WorldEvent};
use plank_items::ItemStack;
use plank_ports::ConnectionId;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use super::admin_common::players;
use crate::game::ServerState;
use crate::game::commands::arguments::world::PlayerView;
use crate::game::commands::arguments::{EntityArgument, ItemArgument, ItemInput, display_name};
use crate::game::commands::level_change::with_level;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key_with,
};
use crate::game::player::Player;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// `GiveCommand.MAX_ALLOWED_ITEMSTACKS`.
const MAX_ALLOWED_ITEMSTACKS: i32 = 100;

/// The pickup sound of a stack that fit.
const PICKUP_SOUND: &str = "minecraft:entity.item.pickup";

/// The inventory operations `/give` and `/clear` need from an online player. The inventory
/// package implements them over the player's inventory and open menu.
pub(crate) trait CommandInventory {
    /// `Inventory.add(stack)`: moves as much of `stack` into the inventory as fits (a player
    /// with infinite materials, i.e. creative, keeps a stack that did not fit at all and the
    /// stack becomes empty); `stack` keeps the rest. Returns whether the call succeeded in
    /// vanilla's sense (something was added, or the creative rule applied).
    fn add_item(&mut self, stack: &mut ItemStack) -> bool;

    /// `Inventory.clearOrCountMatchingItems(predicate, count_only, max_count, craftSlots)`:
    /// over the main inventory, armour, off hand, the carried stack and the 2x2 crafting grid,
    /// removes (or only counts, with `count_only`) up to `max_count` matching items (`-1` for
    /// no limit); each grid cell it empties sends window 0's result at once. Returns how many
    /// matched.
    fn clear_or_count(
        &mut self,
        predicate: &dyn Fn(&ItemStack) -> bool,
        count_only: bool,
        max_count: i32,
    ) -> i32;

    /// `containerMenu.broadcastChanges()`: sends what changed to the client.
    fn broadcast_changes(&mut self);

    /// `inventoryMenu.slotsChanged(inventory)` (after a clear): window 0's crafting result is
    /// recomputed and sent again.
    fn inventory_slots_changed(&mut self) {}
}

/// The inventory of the online player `connection`.
pub(crate) fn command_inventory(
    state: &mut ServerState,
    connection: ConnectionId,
) -> Option<&mut dyn CommandInventory> {
    state
        .players
        .get_mut(&connection)
        .map(|player| player as &mut dyn CommandInventory)
}

/// The player's inventory and menus: `Inventory.add` (creative players have infinite
/// materials), `clearOrCountMatchingItems` over the inventory, the 2x2 grid and the carried
/// stack, and the container menu's `broadcastChanges`.
impl CommandInventory for Player {
    fn add_item(&mut self, stack: &mut ItemStack) -> bool {
        let infinite_materials = self.game_mode() == plank_types::GameMode::Creative;
        self.inventory_mut().items.add(stack, infinite_materials)
    }

    fn clear_or_count(
        &mut self,
        predicate: &dyn Fn(&ItemStack) -> bool,
        count_only: bool,
        max_count: i32,
    ) -> i32 {
        let mut out = plank_game::menu::MenuOutput::default();
        let inv = self.inventory_mut();
        let count =
            inv.menus
                .clear_or_count(&mut inv.items, predicate, count_only, max_count, &mut out);
        crate::game::inventory::send_packets(self, out.packets);
        count
    }

    fn broadcast_changes(&mut self) {
        let mut out = plank_game::menu::MenuOutput::default();
        let inv = self.inventory_mut();
        // A container menu needs its storage, which only the game loop can lend: its changes
        // go out with the menu broadcast later in the tick (M7 W4-M).
        if inv.menus.open_menu().is_some() {
            return;
        }
        inv.menus.broadcast_changes(&mut inv.items, None, &mut out);
        // The inventory trigger runs inside the broadcast, before the slot updates.
        // (The announcement rule is read where the game loop has the level; the default
        // is on.)
        crate::game::recipes::inventory_changed(self, true);
        crate::game::inventory::send_packets(self, out.packets);
    }

    fn inventory_slots_changed(&mut self) {
        let mut out = plank_game::menu::MenuOutput::default();
        let inv = self.inventory_mut();
        inv.menus.inventory_grid_changed(&mut inv.items, &mut out);
        crate::game::inventory::send_packets(self, out.packets);
    }
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let count = argument("count", integer_min(1)).runs(registry, |context, exec| {
        let count = plank_brigadier::arguments::get_integer(context, "count")?;
        give(context, exec, count)
    });
    let item = argument("item", ItemArgument)
        .runs(registry, |context, exec| give(context, exec, 1))
        .then(count);
    let node = literal("give")
        .requires(Requirement::Level(LEVEL))
        .then(argument("targets", EntityArgument::players()).then(item));
    registry.register(node);
}

/// What giving one player a count of an item does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum GiveEffect {
    /// A stack fit completely: the pickup sound plays and the menu broadcasts its changes.
    Added,
    /// This remainder is dropped at the player.
    Drop(ItemStack),
}

/// Gives `count` of `prototype` to one inventory in stacks of at most the max stack size
/// (vanilla's loop in `giveItem`).
pub(crate) fn give_to(
    inventory: &mut dyn CommandInventory,
    prototype: &ItemStack,
    count: i32,
) -> Vec<GiveEffect> {
    let max = prototype.max_stack_size().max(1);
    let mut remaining = count;
    let mut effects = Vec::new();
    while remaining > 0 {
        let size = max.min(remaining);
        remaining -= size;
        let mut stack = prototype.copy_with_count(size);
        let added = inventory.add_item(&mut stack);
        if added && stack.is_empty() {
            effects.push(GiveEffect::Added);
        } else {
            effects.push(GiveEffect::Drop(stack));
        }
    }
    effects
}

fn give(context: &Context, exec: &mut Exec<'_>, count: i32) -> CommandOutcome {
    let input = context.argument::<ItemInput>("item")?.clone();
    let targets = players(context, exec, "targets")?;
    let prototype = input.create_stack(1)?;
    let max_allowed = prototype
        .max_stack_size()
        .saturating_mul(MAX_ALLOWED_ITEMSTACKS);
    if count > max_allowed {
        return Err(too_many_items(max_allowed, &prototype));
    }
    for target in &targets {
        // The overflow is dropped in the target's own level.
        with_level(exec, target.level, |exec| {
            let effects = match command_inventory(exec.state(), target.connection) {
                Some(inventory) => give_to(inventory, &prototype, count),
                None => return,
            };
            for effect in effects {
                match effect {
                    GiveEffect::Added => {
                        play_pickup_sound(exec.state(), target);
                        if let Some(inventory) = command_inventory(exec.state(), target.connection)
                        {
                            inventory.broadcast_changes();
                        }
                    }
                    GiveEffect::Drop(stack) => drop_at(exec.state(), target, stack),
                }
            }
        });
    }
    let name = display_name(&prototype);
    let message = match targets.as_slice() {
        [only] => TextComponent::translatable_with(
            "commands.give.success.single",
            vec![
                TranslationArg::Int(count),
                TranslationArg::Component(name),
                TranslationArg::Component(only.display_name.clone()),
            ],
        ),
        _ => TextComponent::translatable_with(
            "commands.give.success.multiple",
            vec![
                TranslationArg::Int(count),
                TranslationArg::Component(name),
                TranslationArg::Int(i32::try_from(targets.len()).unwrap_or(i32::MAX)),
            ],
        ),
    };
    exec.success(message, true);
    Ok(i32::try_from(targets.len()).unwrap_or(i32::MAX).into())
}

/// `commands.give.failed.toomanyitems` (limit, display name).
fn too_many_items(max_allowed: i32, prototype: &ItemStack) -> CommandSyntaxError {
    command_error_key_with(
        "commands.give.failed.toomanyitems",
        vec![
            TranslationArg::Int(max_allowed),
            TranslationArg::Component(display_name(prototype)),
        ],
    )
}

/// Two random floats in `[0, 1)` from the world's seed source (the player's random in
/// vanilla).
fn random_floats(state: &mut ServerState) -> [f32; 4] {
    let seed = state.block_changes.next_seed().cast_unsigned();
    let more = state.block_changes.next_seed().cast_unsigned();
    // 24 random bits per float, like `nextFloat`.
    #[allow(clippy::cast_precision_loss)]
    let float = |bits: u64| (bits & 0xFF_FFFF) as f32 / (1u32 << 24) as f32;
    [
        float(seed),
        float(seed >> 32),
        float(more),
        float(more >> 32),
    ]
}

/// The pickup sound at the player for everyone in range (`playSound(null, ...)`).
fn play_pickup_sound(state: &mut ServerState, target: &PlayerView) {
    let Some(sound) = plank_data::registry::static_registry("minecraft:sound_event")
        .and_then(|r| r.id_of(PICKUP_SOUND))
    else {
        return;
    };
    let [a, b, _, _] = random_floats(state);
    // Played at once, before the inventory's broadcast (vanilla's order).
    crate::game::inventory::play_sound_now(
        state,
        sound,
        SoundSource::Players,
        [target.pos.x, target.pos.y, target.pos.z],
        0.2,
        ((a - b) * 0.7 + 1.0) * 2.0,
    );
}

/// `createItemStackToDrop(stack, false, false)` with no pickup delay: at the player's eye
/// height minus 0.3, thrown forward with a little random spread.
fn drop_at(state: &mut ServerState, target: &PlayerView, stack: ItemStack) {
    if stack.is_empty() {
        return;
    }
    let [dir, pow, up_a, up_b] = random_floats(state);
    let (pitch, yaw) = target.rot;
    let to_radians = std::f32::consts::PI / 180.0;
    let (sin_x, cos_x) = (pitch * to_radians).sin_cos();
    let (sin_y, cos_y) = (yaw * to_radians).sin_cos();
    let dir = dir * std::f32::consts::TAU;
    let pow = 0.02 * pow;
    let motion = [
        f64::from(-sin_y * cos_x * 0.3) + f64::from(dir).cos() * f64::from(pow),
        f64::from(-sin_x * 0.3 + 0.1 + (up_a - up_b) * 0.1),
        f64::from(cos_y * cos_x * 0.3) + f64::from(dir).sin() * f64::from(pow),
    ];
    let pos = [
        target.pos.x,
        // `getEyeY`: the float eye height widened (1.62f), then `- 0.3f`.
        target.pos.y + widened_eye_height(target.eye_height) - f64::from(0.3f32),
        target.pos.z,
    ];
    state
        .block_changes
        .context
        .events
        .push(WorldEvent::SpawnItem {
            pos,
            stack,
            motion: Some(motion),
            pickup_delay: 0,
            thrower: None,
            owner: Some(target.uuid.as_u128()),
            draws_motion: false,
        });
}

/// `getEyeHeight()` as `getEyeY` adds it: the float eye height widened (1.62f is
/// 1.6200000047683716).
#[allow(clippy::cast_possible_truncation, reason = "the eye height is a float")]
fn widened_eye_height(eye_height: f64) -> f64 {
    f64::from(eye_height as f32)
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemStack};

    use super::super::setblock::test_support::{args, join, key, server};
    use super::*;

    /// An inventory with room for `free` items of anything.
    struct Room {
        free: i32,
        added: Vec<ItemStack>,
        broadcasts: usize,
    }

    impl CommandInventory for Room {
        fn add_item(&mut self, stack: &mut ItemStack) -> bool {
            let moved = self.free.min(stack.count());
            if moved == 0 {
                return false;
            }
            self.free -= moved;
            self.added.push(stack.split(moved));
            true
        }

        fn clear_or_count(
            &mut self,
            predicate: &dyn Fn(&ItemStack) -> bool,
            _count_only: bool,
            _max_count: i32,
        ) -> i32 {
            self.added
                .iter()
                .filter(|s| predicate(s))
                .map(ItemStack::count)
                .sum()
        }

        fn broadcast_changes(&mut self) {
            self.broadcasts += 1;
        }
    }

    fn stick(count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name("minecraft:stick").unwrap(), count)
    }

    #[test]
    fn gives_in_stacks_and_drops_what_does_not_fit() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut inventory = Room {
            free: 100,
            added: Vec::new(),
            broadcasts: 0,
        };
        let effects = give_to(&mut inventory, &stick(1), 130);
        assert_eq!(
            effects,
            [
                GiveEffect::Added,
                GiveEffect::Drop(stick(28)),
                GiveEffect::Drop(stick(2)),
            ]
        );
        let added: Vec<i32> = inventory.added.iter().map(ItemStack::count).collect();
        assert_eq!(added, [64, 36]);
        // Unstackable items go one by one.
        let sword = ItemStack::of(ItemId::from_name("minecraft:diamond_sword").unwrap(), 1);
        let mut inventory = Room {
            free: 2,
            added: Vec::new(),
            broadcasts: 0,
        };
        let effects = give_to(&mut inventory, &sword, 3);
        assert_eq!(
            effects,
            [
                GiveEffect::Added,
                GiveEffect::Added,
                GiveEffect::Drop(sword)
            ]
        );
    }

    #[test]
    fn feedback_names_the_item_and_the_players() {
        let mut server = server();
        server.run("give Alex stick 3");
        let chats = server.chats();
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0]), "commands.give.success.single");
        let rendered = args(&chats[0]);
        assert_eq!(rendered[0], "3");
        assert_eq!(rendered[2], "Alex");
        let bravo = join(
            &mut server.state,
            &server.storage,
            &server.channel,
            2,
            "Bravo",
        );
        drop(bravo);
        server.chats();
        server.run("give @a minecraft:apple");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.give.success.multiple");
        assert_eq!(args(&chats[0])[0], "1");
        assert_eq!(args(&chats[0])[2], "2");
    }

    #[test]
    fn limits_and_item_errors() {
        let mut server = server();
        server.run("give Alex stick 6401");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.give.failed.toomanyitems");
        assert_eq!(args(&chats[0])[0], "6400");
        server.run("give Alex stick 6400");
        assert_eq!(server.only_key(), "commands.give.success.single");
        server.run("give Alex diamond_sword[max_stack_size=64]");
        assert_eq!(server.only_key(), "arguments.item.malformed");
        server.run("give Alex diamond_sword 101");
        assert_eq!(server.only_key(), "commands.give.failed.toomanyitems");
        server.run("give Alex nope");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "argument.item.id.invalid");
    }

    #[test]
    fn display_name_hover_shows_the_item() {
        use plank_types::text::{Content, HoverEvent};
        let mut server = server();
        server.run("give Alex stick[custom_name='Blade']");
        let chats = server.chats();
        let Content::Translatable { args, .. } = &chats[0].content else {
            panic!("{chats:?}");
        };
        let name = args[1].as_component().unwrap();
        assert!(matches!(
            name.style.hover_event,
            Some(HoverEvent::ShowItem { .. })
        ));
    }

    #[test]
    fn gives_into_the_inventory_and_drops_the_overflow_for_the_target() {
        let mut server = server();
        // 36 slots of 64: 2304 fit, 96 are dropped (a stack of 64, then 32).
        server.run("give Alex stone 2400");
        assert_eq!(server.only_key(), "commands.give.success.single");
        let stone = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 64);
        let inv = &server.state.players[&1].inventory().items;
        assert!((0..36).all(|i| inv.stack(i) == Some(stone.clone())));
        // The overflow spawns at the next broadcast, reserved for Alex.
        server.state.tick(std::time::Instant::now());
        let uuid = server.state.players[&1].uuid().as_u128();
        let items = server.state.item_snapshot();
        let counts: Vec<i32> = items.iter().map(|(stack, _, _)| stack.count()).collect();
        assert_eq!(counts, [64, 32]);
        assert!(
            items
                .iter()
                .all(|(_, owner, delay)| *owner == Some(uuid) && *delay == 0)
        );
    }

    #[test]
    fn rcon_feedback_names_the_item_in_english() {
        let mut server = server();
        let (reply, answer) = flume::bounded(1);
        server.state.handle(
            crate::game::Inbound::Rcon {
                id: 1,
                command: "give Alex stick 3".to_owned(),
                reply,
            },
            std::time::Instant::now(),
        );
        assert_eq!(answer.try_recv().unwrap(), "Gave 3 [Stick] to Alex");
        // A block item's name comes from the block keys.
        let (reply, answer) = flume::bounded(1);
        server.state.handle(
            crate::game::Inbound::Rcon {
                id: 1,
                command: "give Alex stone".to_owned(),
                reply,
            },
            std::time::Instant::now(),
        );
        assert_eq!(answer.try_recv().unwrap(), "Gave 1 [Stone] to Alex");
    }

    #[test]
    fn creative_players_keep_nothing_that_does_not_fit() {
        let mut server = server();
        server
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .change_game_mode(plank_types::GameMode::Creative);
        server.run("give Alex stone 2400");
        server.state.tick(std::time::Instant::now());
        // `Inventory.add` with infinite materials: the rest is destroyed, nothing drops.
        assert_eq!(server.state.item_count(), 0);
    }
}
