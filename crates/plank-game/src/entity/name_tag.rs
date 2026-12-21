//! Naming a living entity with a name tag (`NameTagItem.interactLivingEntity`): a tag with a
//! `custom_name` component names any living entity but a player, and a named mob becomes
//! persistent. The component's text may be empty (Paper 26.3 applies it; only a tag without
//! the component does nothing). The item's consumption is the caller's (the hand rules of the
//! application; creative keeps it).
//!
//! The name is stored as NBT: for a mob, `CustomName` on the entity and the synched data slot,
//! which the application fills from the component; for an armor stand, the stored compound the
//! static entity's view reads.

use crate::entity::EntityKind;
use crate::entity::static_entity::StaticKind;
use crate::world::BlockWorld;
use plank_items::codec::Codec;
use plank_items::ops::NbtOps;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_nbt::Tag;

/// The custom name a name tag carries, as stored NBT: its `custom_name` component encoded
/// with the component codec. `None` for another item or a tag without the component (an
/// empty text is still a name).
pub fn name_of(stack: &ItemStack) -> Option<Tag> {
    if stack.item().name() != "minecraft:name_tag" {
        return None;
    }
    let ComponentValue::Text(text) = stack.get(ComponentType::CUSTOM_NAME)? else {
        return None;
    };
    text.encode(&NbtOps).ok()
}

/// `setCustomName(tag)` on the stored entity `id`: a mob (which also becomes persistent) or
/// an armor stand accepts a name; anything else, a removed entity included, does not.
/// Returns whether the entity was named.
pub fn apply(world: &mut dyn BlockWorld, id: i32, tag: &Tag) -> bool {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return false;
    };
    if !entity.base.is_alive() {
        return false;
    }
    let named = match &mut entity.kind {
        EntityKind::Mob(mob) => {
            mob.mob.persistence_required = true;
            true
        }
        EntityKind::Static(stored) if stored.kind() == Some(StaticKind::ArmorStand) => {
            stored.raw.insert("CustomName", tag.clone());
            true
        }
        _ => false,
    };
    if named {
        entity.base.custom_name = Some(tag.clone());
        // A mob's synched name slot is the caller's (its wire form needs the protocol); the
        // static entity's view derives it from the stored compound.
        if let EntityKind::Mob(mob) = &mut entity.kind
            && let Ok(name) =
                plank_items::components::text::decode_component(&plank_items::ops::NbtOps, tag, 0)
        {
            // `Entity.setCustomName` is virtual: a species may react to its new name (a
            // vindicator named "Johnny" becomes a Johnny).
            crate::entity::mob::kinds::set_custom_name(&mut mob.species, &name);
        }
    }
    named
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::entity::static_entity::{armor_stand, place};
    use crate::world::memory::MemoryWorld;
    use plank_items::ItemId;
    use plank_items::components::text::Text;
    use plank_types::Vec3;

    fn tag(item: &str, name: Option<&str>) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut stack = ItemStack::of(ItemId::from_name(item).unwrap(), 1);
        if let Some(name) = name {
            stack.set(
                ComponentType::CUSTOM_NAME,
                ComponentValue::Text(Arc::new(Text::literal(name))),
            );
        }
        stack
    }

    #[test]
    fn only_a_name_tag_with_a_text_names() {
        assert_eq!(name_of(&tag("minecraft:name_tag", None)), None);
        // Paper 26.3 applies an empty text too: the component is the rule.
        assert_eq!(
            name_of(&tag("minecraft:name_tag", Some(""))),
            Some(Tag::String(String::new()))
        );
        assert_eq!(
            name_of(&tag("minecraft:name_tag", Some("Bob"))),
            Some(Tag::String("Bob".into()))
        );
        // Another item carrying a custom name is not a name tag.
        assert_eq!(name_of(&tag("minecraft:stick", Some("Bob"))), None);
    }

    #[test]
    fn a_named_mob_becomes_persistent() {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
        let name = Tag::String("Bob".into());
        assert!(apply(&mut world, id, &name));
        let entity = world.context_ref().entities.get(id).unwrap();
        assert_eq!(entity.base.custom_name, Some(name));
        match &entity.kind {
            EntityKind::Mob(mob) => assert!(mob.mob.persistence_required),
            _ => panic!("not a mob"),
        }
    }

    #[test]
    fn a_stand_is_named_in_its_stored_compound() {
        let mut world = MemoryWorld::new();
        let raw = armor_stand::new_raw(Vec3::new(0.5, 64.0, 0.5), 0.0, None);
        let id = place::spawn(&mut world, raw).expect("spawned");
        let name = Tag::String("Stan".into());
        assert!(apply(&mut world, id, &name));
        let entity = world.context_ref().entities.get(id).unwrap();
        assert_eq!(entity.base.custom_name, Some(name.clone()));
        match &entity.kind {
            EntityKind::Static(stored) => {
                assert_eq!(stored.raw.get("CustomName"), Some(&name));
            }
            _ => panic!("not a static entity"),
        }
    }

    #[test]
    fn a_vindicator_named_johnny_hunts_everyone() {
        use crate::entity::ai::test_support::Harness;
        use crate::entity::mob::kinds::vindicator::VindicatorGoal;

        let mut h = Harness::new("minecraft:vindicator", Vec3::new(0.5, 64.0, 0.5));
        h.world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, 0.5));
        let mut goal = VindicatorGoal::JohnnyAttack(None);
        assert!(!h.run(|cx| goal.can_use(cx)), "not Johnny yet");
        assert!(apply(&mut h.world, h.id, &Tag::String("Johnny".into())));
        assert!(h.run(|cx| goal.can_use(cx)), "Johnny hunts the cow");
        // The flag is never cleared: another name keeps it.
        assert!(apply(&mut h.world, h.id, &Tag::String("Bob".into())));
        assert!(h.run(|cx| goal.can_use(cx)));
    }

    #[test]
    fn only_the_exact_name_johnny_sets_the_flag() {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:vindicator", Vec3::new(0.5, 64.0, 0.5));
        assert!(apply(&mut world, id, &Tag::String("johnny".into())));
        assert!(apply(&mut world, id, &Tag::String("Johnny ".into())));
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
            panic!("not a mob")
        };
        assert!(
            matches!(&mob.species, crate::entity::mob::species::Species::Vindicator(data) if !data.johnny)
        );
        assert!(apply(&mut world, id, &Tag::String("Johnny".into())));
        let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
            panic!("not a mob")
        };
        assert!(
            matches!(&mob.species, crate::entity::mob::species::Species::Vindicator(data) if data.johnny)
        );
    }

    #[test]
    fn a_removed_entity_takes_no_name() {
        let mut world = MemoryWorld::new();
        let id = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
        crate::entity::mob::remove_mob(&mut world, id, crate::entity::RemovalReason::Discarded);
        assert!(!apply(&mut world, id, &Tag::String("Bob".into())));
    }
}
