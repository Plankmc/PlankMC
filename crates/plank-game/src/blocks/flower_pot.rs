//! Flower pots: filling an empty pot with a pottable block, taking the plant out again, and
//! the `pot_flower` statistic.
//!
//! The potted blocks are the registry's `potted_<content>` blocks; the two azalea bushes
//! carry a different suffix.

use plank_items::{ItemId, ItemStack};

use crate::blocks::families::state::name;
use crate::entity::EntityRef;
use crate::interaction::place::block_of_item;
use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{
    InteractionResult, SwingSource, UseContext, UseOutcome, UseReply,
};
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// The class of the flower pot blocks (empty and potted alike).
const FLOWER_POT_CLASS: &str = "FlowerPotBlock";

/// Whether `state` is a flower pot block (empty or holding a plant).
fn is_flower_pot(state: u16) -> bool {
    plank_data::physics::block_of_state(state).is_some_and(|block| block.class == FLOWER_POT_CLASS)
}

/// The state of the pot holding `content`, when `content` has a potted form.
fn potted_state(content: &str) -> Option<u16> {
    let path = content.strip_prefix("minecraft:")?;
    let potted = match path {
        "azalea" => "minecraft:potted_azalea_bush",
        "flowering_azalea" => "minecraft:potted_flowering_azalea_bush",
        other => return plank_data::blocks::default_state(&format!("minecraft:potted_{other}")),
    };
    plank_data::blocks::default_state(potted)
}

/// The plant item a potted block holds (`new ItemStack(this.potted)`), from the potted
/// block's name.
fn plant_of(potted: &str) -> Option<ItemStack> {
    let path = potted.strip_prefix("minecraft:potted_")?;
    let item = match path {
        "azalea_bush" => "minecraft:azalea",
        "flowering_azalea_bush" => "minecraft:flowering_azalea",
        other => {
            return ItemId::from_name(&format!("minecraft:{other}")).map(|id| ItemStack::of(id, 1));
        }
    };
    ItemId::from_name(item).map(|id| ItemStack::of(id, 1))
}

/// `FlowerPotBlock.useItemOn`: a block item with a potted form fills an empty pot (counts the
/// statistic, consumes one) and is consumed without effect when the pot already holds a
/// plant; anything else asks for the empty-hand use. `None` for another block.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    if !is_flower_pot(state) {
        return None;
    }
    let potted = block_of_item(stack).map(name).and_then(potted_state);
    // A filled pot: the potted form of the held block is consumed; anything else asks for
    // the empty-hand use, which takes the plant out.
    if name(state) != "minecraft:flower_pot" {
        return Some(UseOutcome::of(if potted.is_some() {
            InteractionResult::Consume
        } else {
            InteractionResult::TryWithEmptyHand
        }));
    }
    let Some(potted) = potted else {
        return Some(UseOutcome::of(InteractionResult::TryWithEmptyHand));
    };
    world.set_block_default(hit.pos, potted, UpdateFlags::ALL);
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(hit.pos),
        &GameEventContext::of(EntityRef::Player(context.placer.entity_id)),
    );
    // `player.awardStat(Stats.POT_FLOWER)` and `itemStack.consume(1, player)`.
    world
        .context()
        .award
        .award_stat(context.placer.entity_id, crate::award::stat::POT_FLOWER, 1);
    if !context.placer.infinite_materials() {
        stack.shrink(1);
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `FlowerPotBlock.useWithoutItem`: an empty pot consumes the click; a filled pot hands its
/// plant back (to the inventory, or dropped by the player when it does not fit), becomes an
/// empty pot, posts `block_change` and succeeds. `None` for another block.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    if !is_flower_pot(state) {
        return None;
    }
    if name(state) == "minecraft:flower_pot" {
        return Some(UseOutcome::of(InteractionResult::Consume));
    }
    let plant = plant_of(name(state))?;
    // `player.addItem(plant)` (or `player.drop` when it does not fit) is the reply; the
    // application runs it after the block change, as vanilla adds the item first.
    world.set_block_default(
        hit.pos,
        plank_data::blocks::default_state("minecraft:flower_pot")?,
        UpdateFlags::ALL,
    );
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(hit.pos),
        &GameEventContext::of(EntityRef::Player(context.placer.entity_id)),
    );
    Some(UseOutcome {
        result: InteractionResult::Success(SwingSource::Client),
        replies: vec![UseReply::GiveItem {
            stack: plant,
            unless_present: false,
        }],
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test data")]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::award::RecordingAwards;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place_context::{Hand, Placer};
    use crate::interaction::use_on::ContainerUse;
    use crate::loot::random::LegacyRandom;
    use crate::world::Direction;
    use crate::world::memory::MemoryWorld;

    fn placer() -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode: plank_types::GameMode::Survival,
            yaw: 0.0,
            pitch: 0.0,
            eyes: Vec3::new(0.5, 1.62, 0.5),
            feet: Vec3::new(0.5, 0.0, 0.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    fn hit(pos: plank_types::BlockPos) -> Hit {
        Hit {
            pos,
            face: Direction::Up,
            location: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 1.0,
                f64::from(pos.z) + 0.5,
            ),
            inside: false,
        }
    }

    fn use_item_on(
        world: &mut MemoryWorld,
        pos: plank_types::BlockPos,
        stack: &mut ItemStack,
    ) -> Option<UseOutcome> {
        let who = placer();
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut no_containers =
            |_: &mut dyn BlockWorld, _: &Placer, _: plank_types::BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers,
            sequences: None,
            hotbar: None,
        };
        let state = world.state(pos);
        super::use_item_on(world, &mut context, stack, state, hit(pos))
    }

    fn use_without_item(world: &mut MemoryWorld, pos: plank_types::BlockPos) -> Option<UseOutcome> {
        let who = placer();
        let mut signs = SignEditors::new();
        let mut random = LegacyRandom::new(1);
        let mut no_containers =
            |_: &mut dyn BlockWorld, _: &Placer, _: plank_types::BlockPos, _: u16| None;
        let containers: &mut ContainerUse<'_> = &mut no_containers;
        let mut context = UseContext {
            luck: 0.0,
            fall_flying: false,
            placer: &who,
            signs: &mut signs,
            random: &mut random,
            containers,
            sequences: None,
            hotbar: None,
        };
        let state = world.state(pos);
        super::use_without_item(world, &mut context, state, hit(pos))
    }

    #[test]
    fn filling_counts_and_taking_out_returns_the_plant() {
        let pos = plank_types::BlockPos::new(0, 0, 0);
        let mut world = MemoryWorld::new();
        world.set_block_default(
            pos,
            plank_data::blocks::default_state("minecraft:flower_pot").unwrap(),
            UpdateFlags::ALL,
        );
        let awards = RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        let mut poppy = ItemStack::of(ItemId::from_name("minecraft:poppy").unwrap(), 2);
        let outcome = use_item_on(&mut world, pos, &mut poppy).unwrap();
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(poppy.count(), 1);
        assert_eq!(name(world.state(pos)), "minecraft:potted_poppy");
        assert!(
            awards
                .log
                .lock()
                .unwrap()
                .contains(&"stat:7:minecraft:pot_flower:1".to_owned())
        );

        // A second block item on the filled pot is consumed without a change.
        let mut daisy = ItemStack::of(ItemId::from_name("minecraft:oxeye_daisy").unwrap(), 1);
        assert_eq!(
            use_item_on(&mut world, pos, &mut daisy).unwrap().result,
            InteractionResult::Consume
        );
        assert_eq!(daisy.count(), 1);
        assert_eq!(name(world.state(pos)), "minecraft:potted_poppy");

        // Taking the plant out: the pot empties and the plant goes to the inventory.
        let outcome = use_without_item(&mut world, pos).unwrap();
        assert_eq!(
            outcome.result,
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(name(world.state(pos)), "minecraft:flower_pot");
        assert_eq!(
            outcome.replies,
            [UseReply::GiveItem {
                stack: ItemStack::of(ItemId::from_name("minecraft:poppy").unwrap(), 1),
                unless_present: false,
            }]
        );
        // The empty pot consumes the click.
        assert_eq!(
            use_without_item(&mut world, pos).unwrap().result,
            InteractionResult::Consume
        );
        // A non-block item on a filled pot asks for the empty-hand use.
        world.set_block_default(
            pos,
            plank_data::blocks::default_state("minecraft:potted_poppy").unwrap(),
            UpdateFlags::ALL,
        );
        let mut stick = ItemStack::of(ItemId::from_name("minecraft:stick").unwrap(), 1);
        assert_eq!(
            use_item_on(&mut world, pos, &mut stick).unwrap().result,
            InteractionResult::TryWithEmptyHand
        );
    }
}
