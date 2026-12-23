//! The game event of a changed equipment slot (`LivingEntity.onEquipItem`); the equip sound
//! stays with the caller.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;

use crate::entity::EntityRef;
use crate::menu::slot::equippable;
use crate::world::BlockWorld;

use super::{GameEvent, GameEventContext, post_game_event};

/// Tells the game that `wearer`'s `slot` went from `old` to `new`: `equip` when the new stack
/// is equippable, else `unequip`, at the wearer's feet with the wearer as the source.
///
/// Nothing is posted when item and components stay the same, when a stored entity has not
/// ticked yet (the equipment it spawns with), for a spectator, or for a player's slot other
/// than the four armor slots. Returns whether a listener was reached.
pub fn post_equip_event(
    world: &mut dyn BlockWorld,
    wearer: EntityRef,
    slot: EquipmentSlot,
    old: &ItemStack,
    new: &ItemStack,
) -> bool {
    if old.is_same_item_same_components(new) {
        return false;
    }
    let mut context = GameEventContext::of(wearer);
    let position = match wearer {
        EntityRef::Stored(id) => {
            let Some(entity) = world.context_ref().entities.get(id) else {
                return false;
            };
            if entity.base.tick_count == 0 {
                return false;
            }
            entity.base.pos
        }
        EntityRef::Player(id) => {
            if !matches!(
                slot,
                EquipmentSlot::Head
                    | EquipmentSlot::Chest
                    | EquipmentSlot::Legs
                    | EquipmentSlot::Feet
            ) {
                return false;
            }
            let Some(player) = world.players().iter().find(|p| p.entity_id == id) else {
                return false;
            };
            if player.spectator {
                return false;
            }
            context.source_flags.stepping_carefully = player.sneaking;
            player.feet
        }
    };
    let event = if equippable(new).is_some() {
        GameEvent::EQUIP
    } else {
        GameEvent::UNEQUIP
    };
    post_game_event(world, event, position, &context)
}

#[cfg(test)]
mod tests {
    use plank_types::{BlockPos, Vec3};

    use super::*;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;

    fn stack(name: &str) -> ItemStack {
        let item = plank_items::ItemId::from_name(name).expect("item");
        ItemStack::of(item, 1)
    }

    fn events(world: &mut MemoryWorld) -> Vec<GameEvent> {
        world.take_game_events().iter().map(|p| p.event).collect()
    }

    #[test]
    fn a_mob_equips_and_unequips_once_it_has_ticked() {
        let mut world = MemoryWorld::new();
        let pos = Vec3::new(8.5, 64.0, 8.5);
        let id = world.add_mob("minecraft:zombie", pos);
        world.listen(BlockPos::new(8, 64, 8), 16);
        world.take_game_events();
        let wearer = EntityRef::Stored(id);
        let (empty, helmet, stick) = (
            ItemStack::EMPTY,
            stack("minecraft:iron_helmet"),
            stack("minecraft:stick"),
        );
        let slot = EquipmentSlot::Head;

        post_equip_event(&mut world, wearer, slot, &empty, &helmet);
        assert!(events(&mut world).is_empty(), "spawn equipment is silent");

        world
            .context()
            .entities
            .get_mut(id)
            .expect("mob")
            .base
            .tick_count = 1;
        post_equip_event(&mut world, wearer, slot, &helmet, &helmet);
        assert!(events(&mut world).is_empty(), "the same stack");
        post_equip_event(&mut world, wearer, slot, &empty, &helmet);
        post_equip_event(&mut world, wearer, slot, &helmet, &empty);
        post_equip_event(&mut world, wearer, EquipmentSlot::Mainhand, &empty, &stick);
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|p| p.event).collect::<Vec<_>>(),
            [GameEvent::EQUIP, GameEvent::UNEQUIP, GameEvent::UNEQUIP]
        );
        assert_eq!(posts[0].origin, pos);
        assert_eq!(posts[0].context.source, Some(wearer));
    }

    #[test]
    fn a_player_only_announces_armor_slots() {
        let mut world = MemoryWorld::new();
        let feet = Vec3::new(8.5, 64.0, 8.5);
        world.add_player(PlayerFacts::standing(7, feet));
        world.listen(BlockPos::new(8, 64, 8), 16);
        let wearer = EntityRef::Player(7);
        let helmet = stack("minecraft:iron_helmet");
        let empty = ItemStack::EMPTY;

        post_equip_event(&mut world, wearer, EquipmentSlot::Offhand, &empty, &helmet);
        assert!(events(&mut world).is_empty());
        post_equip_event(&mut world, wearer, EquipmentSlot::Head, &empty, &helmet);
        assert_eq!(events(&mut world), [GameEvent::EQUIP]);

        let mut spectator = PlayerFacts::standing(7, feet);
        spectator.spectator = true;
        world.add_player(spectator);
        post_equip_event(&mut world, wearer, EquipmentSlot::Head, &empty, &helmet);
        assert!(events(&mut world).is_empty());
    }
}
