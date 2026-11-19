//! `/clear [<targets> [<item> [<maxCount>]]]` (level 2; vanilla `ClearInventoryCommands`).
//!
//! Without targets the source's player is cleared (`permissions.requires.player`
//! otherwise); without an item every item matches; `maxCount` limits how many items are
//! removed, and 0 only counts them. Each target's inventory, carried stack and 2x2 crafting
//! grid are cleared through [`CommandInventory`](super::give::CommandInventory) and the
//! changes are sent, then window 0's crafting result is sent again
//! (`inventoryMenu.slotsChanged`, which also moves window 0's state id on).
//!
//! Vanilla's response tracker reports, broadcast to ops: `commands.clear.success.single`
//! (total, player) when exactly one player had matching items, else `.multiple` (total,
//! number of such players); `commands.clear.test.*` when only counting. When nothing matched
//! at all the command fails with `clear.failed.single` (player) for one target or
//! `clear.failed.multiple` (number of targets). The result is the total.

use plank_brigadier::arguments::{get_integer, integer_min};
use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_items::ItemStack;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use super::admin_common::players;
use super::gamemode::source_player;
use super::give::command_inventory;
use crate::game::commands::arguments::world::PlayerView;
use crate::game::commands::arguments::{EntityArgument, ItemPredicate, ItemPredicateArgument};
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let max_count = argument("maxCount", integer_min(0)).runs(registry, |context, exec| {
        let targets = players(context, exec, "targets")?;
        let predicate = context.argument::<ItemPredicate>("item")?.clone();
        let max = get_integer(context, "maxCount")?;
        clear(exec, &targets, Some(&predicate), max)
    });
    let item = argument("item", ItemPredicateArgument)
        .runs(registry, |context, exec| {
            let targets = players(context, exec, "targets")?;
            let predicate = context.argument::<ItemPredicate>("item")?.clone();
            clear(exec, &targets, Some(&predicate), -1)
        })
        .then(max_count);
    let targets = argument("targets", EntityArgument::players())
        .runs(registry, |context: &Context, exec| {
            let targets = players(context, exec, "targets")?;
            clear(exec, &targets, None, -1)
        })
        .then(item);
    let node = literal("clear")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let target = source_player(exec)?;
            clear(exec, &[target], None, -1)
        })
        .then(targets);
    registry.register(node);
}

/// `clearInventory(source, players, predicate, maxCount)`.
fn clear(
    exec: &mut Exec<'_>,
    targets: &[PlayerView],
    predicate: Option<&ItemPredicate>,
    max_count: i32,
) -> CommandOutcome {
    let count_only = max_count == 0;
    let test = |stack: &ItemStack| predicate.is_none_or(|p| p.test(stack));
    let mut results = Vec::with_capacity(targets.len());
    for target in targets {
        let value = match command_inventory(exec.state(), target.connection) {
            Some(inventory) => {
                let value = inventory.clear_or_count(&test, count_only, max_count);
                if !count_only {
                    inventory.broadcast_changes();
                    inventory.inventory_slots_changed();
                }
                value
            }
            None => 0,
        };
        results.push((target, value));
    }
    let message = report(&results, count_only)?;
    exec.success(message, true);
    Ok(results.iter().map(|(_, v)| *v).sum::<i32>().into())
}

/// The response tracker of `clearInventory`: the success message, or the failure when no
/// item matched.
fn report(
    results: &[(&PlayerView, i32)],
    count_only: bool,
) -> Result<TextComponent, CommandSyntaxError> {
    let total: i32 = results.iter().map(|(_, v)| *v).sum();
    if total == 0 {
        return Err(match results {
            [(only, _)] => {
                command_error_key("clear.failed.single", vec![only.display_name.clone()])
            }
            _ => command_error_key_with(
                "clear.failed.multiple",
                vec![TranslationArg::Int(count(results.len()))],
            ),
        });
    }
    let kind = if count_only { "test" } else { "success" };
    let non_zero: Vec<&PlayerView> = results
        .iter()
        .filter(|(_, v)| *v != 0)
        .map(|(p, _)| *p)
        .collect();
    Ok(match non_zero.as_slice() {
        [only] => TextComponent::translatable_with(
            format!("commands.clear.{kind}.single"),
            vec![
                TranslationArg::Int(total),
                TranslationArg::Component(only.display_name.clone()),
            ],
        ),
        _ => TextComponent::translatable_with(
            format!("commands.clear.{kind}.multiple"),
            vec![
                TranslationArg::Int(total),
                TranslationArg::Int(count(non_zero.len())),
            ],
        ),
    })
}

fn count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::super::setblock::test_support::{args, key, server};
    use super::*;

    fn view(connection: u64, name: &str) -> PlayerView {
        PlayerView::new(connection, uuid::Uuid::nil(), name, Vec3::ZERO)
    }

    fn rendered(component: &TextComponent) -> (String, Vec<String>) {
        (key(component), args(component))
    }

    #[test]
    fn the_tracker_reports_like_vanilla() {
        let (a, b) = (view(1, "A"), view(2, "B"));
        let one = report(&[(&a, 3)], false).unwrap();
        assert_eq!(
            rendered(&one),
            (
                "commands.clear.success.single".into(),
                vec!["3".into(), "A".into()]
            )
        );
        // Only players with matching items count; one of two is still `single`.
        let one_of_two = report(&[(&a, 0), (&b, 2)], true).unwrap();
        assert_eq!(
            rendered(&one_of_two),
            (
                "commands.clear.test.single".into(),
                vec!["2".into(), "B".into()]
            )
        );
        let both = report(&[(&a, 1), (&b, 2)], false).unwrap();
        assert_eq!(
            rendered(&both),
            (
                "commands.clear.success.multiple".into(),
                vec!["3".into(), "2".into()]
            )
        );
        let none = report(&[(&a, 0)], false).unwrap_err();
        assert_eq!(none.error_type().translation_key(), "clear.failed.single");
        let none = report(&[(&a, 0), (&b, 0)], false).unwrap_err();
        assert_eq!(none.error_type().translation_key(), "clear.failed.multiple");
    }

    #[test]
    fn an_empty_inventory_fails_for_the_player() {
        let mut server = server();
        server.run("clear");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "clear.failed.single");
        assert_eq!(args(&chats[0]), ["Alex"]);
        server.run("clear Alex #logs[count=1] 0");
        assert_eq!(server.only_key(), "clear.failed.single");
        server.run("clear Alex nope");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "argument.item.id.invalid");
    }

    #[test]
    fn rcon_failure_is_english() {
        let mut server = server();
        let (reply, answer) = flume::bounded(1);
        server.state.handle(
            crate::game::Inbound::Rcon {
                id: 1,
                command: "clear Alex".to_owned(),
                reply,
            },
            std::time::Instant::now(),
        );
        assert_eq!(
            answer.try_recv().unwrap(),
            "No items were found on player Alex"
        );
    }

    fn item(name: &str, count: i32) -> ItemStack {
        ItemStack::of(plank_items::ItemId::from_name(name).unwrap(), count)
    }

    #[test]
    fn clears_and_counts_the_inventory_grid_and_carried_stack() {
        let mut server = server();
        {
            let inv = server.state.players.get_mut(&1).unwrap().inventory_mut();
            inv.items.set_stack(3, item("minecraft:stone", 10));
            inv.items.set_stack(20, item("minecraft:dirt", 4));
            // The helmet slot and the 2x2 grid count too, and so does the carried stack.
            inv.items.set_stack(39, item("minecraft:stone", 1));
            inv.menus.inventory.local[0] =
                plank_items::ItemSlot::from_stack(item("minecraft:stone", 2));
            inv.menus.inventory.core.carried = item("minecraft:stone", 3);
        }
        server.run("clear Alex stone 0");
        let chats = server.chats();
        assert_eq!(
            rendered(&chats[0]),
            (
                "commands.clear.test.single".into(),
                vec!["16".into(), "Alex".into()]
            )
        );
        server.run("clear Alex stone 12");
        let chats = server.chats();
        assert_eq!(
            rendered(&chats[0]),
            (
                "commands.clear.success.single".into(),
                vec!["12".into(), "Alex".into()]
            )
        );
        {
            let inv = &server.state.players[&1].inventory();
            // Slots in order: the first stone stack (10), then the helmet (1), then one of the
            // grid's two.
            assert_eq!(inv.items.stack(3), Some(ItemStack::EMPTY));
            assert_eq!(inv.items.stack(39), Some(ItemStack::EMPTY));
            assert_eq!(
                inv.menus.inventory.local[0].stack(),
                Some(&item("minecraft:stone", 1))
            );
            assert_eq!(inv.menus.inventory.core.carried, item("minecraft:stone", 3));
        }
        server.run("clear Alex");
        let chats = server.chats();
        assert_eq!(
            rendered(&chats[0]),
            (
                "commands.clear.success.single".into(),
                vec!["8".into(), "Alex".into()]
            )
        );
        let inv = &server.state.players[&1].inventory();
        assert!((0..43).all(|i| inv.items.stack(i) == Some(ItemStack::EMPTY)));
        assert!(inv.menus.inventory.core.carried.is_empty());
        // The client was sent the changes (window 0).
        server.state.tick(std::time::Instant::now());
    }

    /// Window 0's `container_set_slot` packets Alex received: `(state id, slot, empty)`.
    fn window0_slots(
        server: &super::super::setblock::test_support::Server,
    ) -> Vec<(i32, i16, bool)> {
        use plank_ports::Outbound;
        use plank_protocol::Decode;
        use plank_protocol::packets::play::ContainerSetSlot;
        use plank_protocol::types::VarInt;
        let recorded = server.alex.0.lock().unwrap();
        recorded
            .iter()
            .filter_map(|m| match m {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    (id == plank_protocol::ids::play::clientbound::CONTAINER_SET_SLOT)
                        .then(|| ContainerSetSlot::decode(&mut body).ok())
                        .flatten()
                }
                _ => None,
            })
            .filter(|p| p.container_id.0 == 0)
            .map(|p| (p.state_id.0, p.slot, p.stack.is_empty()))
            .collect()
    }

    #[test]
    fn clear_resends_the_crafting_result_after_the_changes() {
        let mut server = server();
        {
            let inv = server.state.players.get_mut(&1).unwrap().inventory_mut();
            inv.items.set_stack(0, item("minecraft:stone", 10));
            inv.menus.inventory.local[1] =
                plank_items::ItemSlot::from_stack(item("minecraft:dirt", 2));
        }
        // The client is shown both stacks first.
        server.state.tick(std::time::Instant::now());
        server.alex.0.lock().unwrap().clear();
        let before = server.state.players[&1]
            .inventory()
            .menus
            .inventory
            .core
            .state_id();
        server.run("clear Alex");
        // The emptied grid cell is set (a result update at once), then window 0's changes
        // (grid cell 2, hotbar 0), then `inventoryMenu.slotsChanged`: the result again.
        assert_eq!(
            window0_slots(&server),
            [
                (before + 1, 0, true),
                (before + 2, 2, true),
                (before + 3, 36, true),
                (before + 4, 0, true)
            ]
        );
        // Counting only sends nothing.
        server.alex.0.lock().unwrap().clear();
        server.run("clear Alex stone 0");
        assert!(window0_slots(&server).is_empty());
    }
}
