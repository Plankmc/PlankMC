//! `/enchant <targets> <enchantment> [<level>]` (level 2; vanilla `EnchantCommand`):
//! applies the enchantment to each living target's main-hand item when the item supports
//! it and the enchantments are compatible, counted with a response tracker; a single
//! target that cannot be enchanted is the named failure.

use plank_brigadier::arguments::integer_min;
use plank_brigadier::{Requirement, argument, literal};
use plank_game::enchant::registry::{Enchantment, enchantments};
use plank_game::entity::EntityKind;
use plank_game::entity::static_entity::StaticKind;
use plank_game::menu::workstation::{
    enchantment_component, enchantment_levels, hover_name, upgrade_enchantment,
};
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::TextComponent;
use plank_types::text::{NamedColor, TextColor, TranslationArg};

use crate::game::ServerState;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{
    EntityArgument, EntitySelector, ResourceArgument, ResourceRef, command_error, text_arg,
};
use crate::game::commands::level_change::{target_level, with_level};
use crate::game::commands::tracker::ResponseTracker;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let level = argument("level", integer_min(0)).runs(registry, |context, exec| {
        let level = *context.argument::<i32>("level")?;
        enchant(context, exec, level)
    });
    let node = argument(
        "enchantment",
        ResourceArgument::new(
            plank_types::Identifier::minecraft("enchantment")
                .unwrap_or_else(|_| unreachable!("a valid registry id")),
        ),
    )
    .runs(registry, |context, exec| enchant(context, exec, 1))
    .then(level);
    let targets = argument("targets", EntityArgument::entities()).then(node);
    registry.register(
        literal("enchant")
            .requires(Requirement::Level(LEVEL))
            .then(targets),
    );
}

/// The `enchantment` argument resolved in the running version's registry.
fn enchantment_of(
    context: &Context,
) -> Result<&'static Enchantment, plank_brigadier::CommandSyntaxError> {
    let reference = context.argument::<ResourceRef>("enchantment")?;
    enchantments().by_key(reference.id.as_str()).ok_or_else(|| {
        command_error(
            "argument.resource.not_found",
            vec![
                text_arg(reference.id.to_string()),
                text_arg(reference.registry.to_string()),
            ],
        )
    })
}

/// `EnchantCommand.enchant`: the targets resolve first (an empty selector
/// is the not-found error), then the enchantment, then the level check.
fn enchant(context: &Context, exec: &mut Exec<'_>, level: i32) -> CommandOutcome {
    let targets = targets(context, exec)?;
    let enchantment = enchantment_of(context)?;
    if level > enchantment.max_level {
        return Err(command_error_key_with(
            "commands.enchant.failed.level",
            vec![
                TranslationArg::Int(level),
                TranslationArg::Int(enchantment.max_level),
            ],
        ));
    }
    let single = targets.len() == 1;
    let mut tracker: ResponseTracker<SelectorTarget> = ResponseTracker::new();
    for target in &targets {
        let changed = with_level(exec, target_level(target), |exec| {
            enchant_one(exec, target, enchantment, level, single)
        });
        match changed {
            Ok(true) => tracker.track(target.clone(), 1),
            Ok(false) => tracker.track(target.clone(), 0),
            Err(error) => return Err(error),
        }
    }
    if tracker.changed() == 0 {
        return Err(command_error_key("commands.enchant.failed", Vec::new()));
    }
    let fullname = fullname(enchantment, level);
    let message = match tracker.only_changed() {
        Some(only) => TextComponent::translatable(
            "commands.enchant.success.single",
            vec![fullname, only.display_name().clone()],
        ),
        None => TextComponent::translatable_with(
            "commands.enchant.success.multiple",
            vec![
                TranslationArg::Component(fullname),
                TranslationArg::Int(i32::try_from(tracker.changed()).unwrap_or(i32::MAX)),
            ],
        ),
    };
    exec.success(message, true);
    Ok(tracker.total().into())
}

/// Whether `target` is living (a player, a mob, or an armor stand).
fn is_living(state: &ServerState, target: &SelectorTarget) -> bool {
    match target {
        SelectorTarget::Player(_) => true,
        SelectorTarget::Entity(entity) => state
            .block_changes
            .context
            .entities
            .get(entity.id)
            .is_some_and(|record| match &record.kind {
                EntityKind::Mob(_) => true,
                EntityKind::Static(stored) => stored.kind() == Some(StaticKind::ArmorStand),
                _ => false,
            }),
    }
}

/// One target: `Ok(changed)`, or the single-target failure vanilla throws.
fn enchant_one(
    exec: &mut Exec<'_>,
    target: &SelectorTarget,
    enchantment: &Enchantment,
    level: i32,
    single: bool,
) -> Result<bool, plank_brigadier::CommandSyntaxError> {
    if !is_living(exec.state(), target) {
        return if single {
            Err(command_error(
                "commands.enchant.failed.entity",
                vec![text_arg(crate::game::commands::arguments::english(
                    target.display_name(),
                ))],
            ))
        } else {
            Ok(false)
        };
    }
    let mut stack = main_hand(exec.state(), target);
    if stack.is_empty() {
        return if single {
            Err(command_error(
                "commands.enchant.failed.itemless",
                vec![text_arg(crate::game::commands::arguments::english(
                    target.display_name(),
                ))],
            ))
        } else {
            Ok(false)
        };
    }
    if can_enchant(enchantment, &stack) && compatible(enchantment, &stack) {
        upgrade_enchantment(&mut stack, enchantment.id, level);
        set_main_hand(exec.state(), target, stack);
        Ok(true)
    } else if single {
        Err(command_error(
            "commands.enchant.failed.incompatible",
            vec![text_arg(hover_name(&stack))],
        ))
    } else {
        Ok(false)
    }
}

/// The target's main-hand stack (empty when it has none).
fn main_hand(state: &ServerState, target: &SelectorTarget) -> ItemStack {
    match target {
        SelectorTarget::Player(player) => state.players.get(&player.connection).map_or_else(
            ItemStack::default,
            crate::game::player::Player::main_hand_stack,
        ),
        SelectorTarget::Entity(entity) => {
            let Some(record) = state.block_changes.context.entities.get(entity.id) else {
                return ItemStack::default();
            };
            match &record.kind {
                EntityKind::Mob(mob) => mob.mob.equipment.get(EquipmentSlot::Mainhand).clone(),
                EntityKind::Static(stored) => {
                    plank_game::entity::static_entity::armor_stand::item_in(
                        stored,
                        EquipmentSlot::Mainhand,
                    )
                }
                _ => ItemStack::default(),
            }
        }
    }
}

/// Writes the enchanted stack back where it came from.
fn set_main_hand(state: &mut ServerState, target: &SelectorTarget, stack: ItemStack) {
    match target {
        SelectorTarget::Player(player) => {
            if let Some(player) = state.players.get_mut(&player.connection) {
                let selected = player.inventory().items.selected();
                player
                    .inventory_mut()
                    .items
                    .set_stack(usize::from(selected), stack);
            }
        }
        SelectorTarget::Entity(entity) => {
            let Some(record) = state.block_changes.context.entities.get_mut(entity.id) else {
                return;
            };
            match &mut record.kind {
                EntityKind::Mob(mob) => {
                    mob.mob.equipment.set(EquipmentSlot::Mainhand, stack);
                }
                EntityKind::Static(stored) => {
                    plank_game::entity::static_entity::armor_stand::set_item_in(
                        stored,
                        EquipmentSlot::Mainhand,
                        &stack,
                    );
                }
                _ => {}
            }
            state.refresh_store_records();
        }
    }
}

/// `Enchantment.canEnchant`: the item is in the supported holder set.
fn can_enchant(enchantment: &Enchantment, stack: &ItemStack) -> bool {
    let item = stack.item();
    enchantment
        .supported_items
        .iter()
        .any(|entry| holder_contains(entry, "minecraft:item", u32::from(item.raw()), item.name()))
}

/// `EnchantmentHelper.isEnchantmentCompatible` over the stack's crafting enchantments.
fn compatible(enchantment: &Enchantment, stack: &ItemStack) -> bool {
    enchantment_levels(stack, enchantment_component(stack))
        .iter()
        .all(|&(id, _)| {
            let Some(other) = enchantments().get(id) else {
                return true;
            };
            // `Enchantment.areCompatible`: not the same enchantment, and neither is in
            // the other's exclusive set.
            other.id != enchantment.id
                && !exclusive_contains(enchantment, other)
                && !exclusive_contains(other, enchantment)
        })
}

fn exclusive_contains(owner: &Enchantment, other: &Enchantment) -> bool {
    owner
        .exclusive_set
        .iter()
        .any(|entry| holder_contains(entry, "minecraft:enchantment", other.id, other.key))
}

/// Whether a holder-set entry (an id or a `#tag`) holds the entry `id` named `name`.
fn holder_contains(entry: &str, registry: &str, id: u32, name: &str) -> bool {
    match entry.strip_prefix('#') {
        Some(tag) => {
            plank_data::tags::registry_tag(registry, tag).is_some_and(|tag| tag.contains(id))
        }
        None => name == entry,
    }
}

/// `Enchantment.getFullname`: the description in gray (red for curses), with the level
/// appended unless both the asked and maximum levels are 1.
fn fullname(enchantment: &Enchantment, level: i32) -> TextComponent {
    let (namespace, path) = enchantment
        .key
        .split_once(':')
        .unwrap_or(("minecraft", enchantment.key));
    let mut result = TextComponent::translatable(
        format!("enchantment.{namespace}.{}", path.replace('/', ".")),
        Vec::new(),
    );
    let curse = plank_data::tags::registry_tag("minecraft:enchantment", "minecraft:curse")
        .is_some_and(|tag| tag.contains(enchantment.id));
    result.style.color = Some(TextColor::Named(if curse {
        NamedColor::Red
    } else {
        NamedColor::Gray
    }));
    if level != 1 || enchantment.max_level != 1 {
        result = result
            .append(TextComponent::text(" "))
            .append(TextComponent::translatable(
                format!("enchantment.level.{level}"),
                Vec::new(),
            ));
    }
    result
}

/// `EntityArgument.getEntities` over the level's players and entities.
fn targets(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<Vec<SelectorTarget>, plank_brigadier::CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("targets")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.targets(&source, &StateWorld::new(state), &entities)
}

#[cfg(test)]
mod tests {
    use plank_game::enchant::registry::enchantments;
    use plank_game::entity::EntityKind;
    use plank_game::menu::workstation::enchantment_levels;
    use plank_items::ComponentType;
    use plank_items::components::equippable::EquipmentSlot;

    use super::super::kill::tests::two;
    use super::super::setblock::test_support::{args, key, server};

    fn enchant_id(name: &str) -> u32 {
        enchantments().by_key(name).unwrap().id
    }

    fn main_hand_levels(server: &super::super::setblock::test_support::Server) -> Vec<(u32, i32)> {
        enchantment_levels(
            &server.state.players[&1].main_hand_stack(),
            ComponentType::ENCHANTMENTS,
        )
    }

    /// The happy path and its failures for one player — in both versions.
    #[test]
    fn one_player() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                // Nothing in hand.
                server.run("enchant @s minecraft:sharpness");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.enchant.failed.itemless",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["Alex"], "{version}");

                server.run("give Alex minecraft:diamond_sword");
                server.chats();
                server.run("enchant @s minecraft:sharpness 3");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.enchant.success.single",
                    "{version}: {chats:?}"
                );
                // The fullname component (the lang subset has no enchantment names, so
                // the keys render as themselves).
                assert_eq!(
                    args(&chats[0]),
                    [
                        "enchantment.minecraft.sharpness enchantment.level.3",
                        "Alex"
                    ],
                    "{version}"
                );
                assert_eq!(
                    main_hand_levels(&server),
                    [(enchant_id("minecraft:sharpness"), 3)],
                    "{version}"
                );

                // The same enchantment again is incompatible (and so is its exclusive kin).
                server.run("enchant @s minecraft:sharpness 5");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.enchant.failed.incompatible",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["Diamond Sword"], "{version}");
                server.run("enchant @s minecraft:smite");
                assert_eq!(
                    server.only_key(),
                    "commands.enchant.failed.incompatible",
                    "{version}"
                );

                // Above the maximum level the command fails before touching anything.
                server.run("enchant @s minecraft:sharpness 6");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.enchant.failed.level", "{version}");
                assert_eq!(args(&chats[0]), ["6", "5"], "{version}");

                // An unsupported item reads as incompatible.
                server.run("clear @s");
                server.run("give Alex minecraft:stick");
                server.chats();
                server.run("enchant @s minecraft:sharpness");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.enchant.failed.incompatible",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["Stick"], "{version}");

                // Unknown enchantment: refused while parsing.
                server.run("enchant @s minecraft:nope");
                assert_eq!(
                    server.only_key(),
                    "argument.resource.not_found",
                    "{version}"
                );
            });
        }
    }

    /// Several targets: mixed results count the changed ones, and nothing changing is
    /// the plain failure.
    #[test]
    fn several_targets() {
        let (mut server, _bravo) = two();
        server.run("give Alex minecraft:diamond_sword");
        server.chats();
        // Alex can, Bravo (empty hand) cannot: the single form names Alex.
        server.run("enchant @a minecraft:sharpness");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.enchant.success.single");
        assert_eq!(
            args(&chats[0]),
            [
                "enchantment.minecraft.sharpness enchantment.level.1",
                "Alex"
            ]
        );
        // Neither can change anything now (Alex already has it, Bravo has no item).
        server.run("enchant @a minecraft:sharpness");
        assert_eq!(server.only_key(), "commands.enchant.failed");
        // Both with swords: the multiple form counts both.
        server.run("give Bravo minecraft:diamond_sword");
        server.run("clear @s");
        server.run("give Alex minecraft:diamond_sword");
        server.chats();
        server.run("enchant @a minecraft:unbreaking 2");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.enchant.success.multiple");
        assert_eq!(
            args(&chats[0]),
            ["enchantment.minecraft.unbreaking enchantment.level.2", "2"]
        );
    }

    /// The targets resolve before the level check: with no matching entity
    /// the not-found error wins over the too-high level.
    #[test]
    fn missing_targets_beat_the_level_check() {
        let mut server = server();
        server.run("enchant @e[type=minecraft:zombie] minecraft:sharpness 10");
        assert_eq!(server.only_key(), "argument.entity.notfound.entity");
    }

    /// A non-living single target is its own failure.
    #[test]
    fn not_living() {
        let mut server = server();
        server.run("summon minecraft:oak_boat 0 -60 0");
        server.chats();
        server.run("enchant @e[type=minecraft:oak_boat,limit=1] minecraft:sharpness");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.enchant.failed.entity");
        assert_eq!(args(&chats[0]), ["Oak Boat"]);
    }

    /// A mob's main hand and an enchanted book (stored enchantments) work too.
    #[test]
    fn mob_and_book() {
        let mut server = server();
        server.run("summon minecraft:zombie 0 -60 0");
        server.run("item replace entity @e[type=minecraft:zombie,limit=1] weapon.mainhand with minecraft:diamond_sword");
        server.chats();
        server.run("enchant @e[type=minecraft:zombie,limit=1] minecraft:sharpness 2");
        let chats = server.chats();
        assert_eq!(
            key(&chats[0]),
            "commands.enchant.success.single",
            "{chats:?}"
        );
        assert_eq!(
            args(&chats[0]),
            [
                "enchantment.minecraft.sharpness enchantment.level.2",
                "Zombie"
            ]
        );
        let levels = {
            let record = server
                .state
                .block_changes
                .context
                .entities
                .iter()
                .find(|e| matches!(&e.kind, EntityKind::Mob(_)))
                .unwrap();
            let EntityKind::Mob(mob) = &record.kind else {
                unreachable!()
            };
            enchantment_levels(
                mob.mob.equipment.get(EquipmentSlot::Mainhand),
                ComponentType::ENCHANTMENTS,
            )
        };
        assert_eq!(levels, [(enchant_id("minecraft:sharpness"), 2)]);

        // No built-in enchantment supports a book, so a book is incompatible (the
        // stored-enchantments component is only reachable through data packs).
        server.run("clear @s");
        server.run("give Alex minecraft:enchanted_book");
        server.chats();
        server.run("enchant @s minecraft:sharpness 4");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.enchant.failed.incompatible");
        assert_eq!(args(&chats[0]), ["Enchanted Book"]);
        assert!(main_hand_levels(&server).is_empty());
    }
}
