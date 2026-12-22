//! What a spawn egg's components set on the mob it spawns: `applyComponentsFromItemStack`
//! (the custom name, the custom data and the species' variant components) and the egg's
//! `entity_data` (`updateCustomEntityTag`: applied when its type is the mob's).
//!
//! Both change a mob that is not in the level yet, after its `finalizeSpawn`, and draw no
//! random number. A baby made by an egg takes the components only.

use std::sync::Arc;

use plank_items::components::nbt::TypedData;
use plank_items::components::text::decode_component;
use plank_items::ops::NbtOps;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_nbt::Tag;

use super::kinds::rabbit;
use super::species::{SalmonSize, Species};
use super::{Mob, refresh_dimensions};
use crate::entity::data::{DataValue, index};
use crate::entity::static_entity::armor_stand::custom_name_of;
use crate::entity::{Entity, EntityKind};

/// The components of `stack` on `entity`, then its synched values.
pub fn apply_components(entity: &mut Entity, stack: &ItemStack) {
    set_components(entity, stack);
    sync(entity);
}

/// The egg a mob comes from, and what its user may set with it.
#[derive(Debug, Clone, Copy)]
pub struct Egg<'a> {
    /// The egg stack.
    pub stack: &'a ItemStack,
    /// Whether a player holding `minecraft.nbt.place` (an operator by default) used it; a
    /// dispenser is no player.
    pub may_place_nbt: bool,
}

/// The `entity_data` keys only such a player may set (Paper's
/// `filtered-entity-tag-nbt-paths`).
const PROTECTED_KEYS: [&str; 3] = ["Pos", "Motion", "sleeping_pos"];

/// The components of the egg, then its `entity_data` when it is for this type of entity
/// (`EntityType.appendDefaultStackConfig`), then the synched values.
pub fn apply_stack_config(entity: &mut Entity, egg: Egg<'_>) {
    set_components(entity, egg.stack);
    if let Some(ComponentValue::EntityData(data)) = egg.stack.get(ComponentType::ENTITY_DATA)
        && i32::try_from(data.kind.id()) == Ok(entity.base.type_id)
    {
        let mut tag = data.tag.clone();
        if !egg.may_place_nbt {
            for key in PROTECTED_KEYS {
                tag.remove(key);
            }
        }
        if crate::entity::nbt::apply_entity_data(entity, &tag)
            == crate::entity::nbt::AppliedLoad::Invalid
        {
            tracing::warn!("a spawn egg's entity data could not be loaded");
        }
    }
    sync(entity);
}

/// Removes the protected keys from the `entity_data` of `stack`. Paper filters the component
/// it spawns from, so the eggs left in the stack lose the keys too.
pub fn strip_protected_data(stack: &mut ItemStack) {
    let Some(ComponentValue::EntityData(data)) = stack.get(ComponentType::ENTITY_DATA) else {
        return;
    };
    if PROTECTED_KEYS.iter().all(|key| data.tag.get(key).is_none()) {
        return;
    }
    let mut data = TypedData::clone(data);
    for key in PROTECTED_KEYS {
        data.tag.remove(key);
    }
    stack.set(
        ComponentType::ENTITY_DATA,
        ComponentValue::EntityData(Arc::new(data)),
    );
}

/// The synched values of the record, and the name slots (a mob's custom name is otherwise
/// synched by whoever sets it).
fn sync(entity: &mut Entity) {
    super::spawn::sync_data(entity);
    let base = &mut entity.base;
    let Some(name) = &base.custom_name else {
        return;
    };
    if let Some(slot) = index(base.type_id, "DATA_CUSTOM_NAME")
        && let Ok(bytes) = plank_nbt::to_network_bytes(name)
    {
        // An optional component: present, then the network NBT of the text.
        let mut payload = vec![1];
        payload.extend_from_slice(&bytes);
        base.data.set(slot, DataValue::Encoded(payload));
    }
    if base.custom_name_visible
        && let Some(slot) = index(base.type_id, "DATA_CUSTOM_NAME_VISIBLE")
    {
        base.data.set(slot, DataValue::Boolean(true));
    }
}

/// `Entity.applyImplicitComponents` with the species' overrides.
fn set_components(entity: &mut Entity, stack: &ItemStack) {
    if let Some(tag) = custom_name_of(stack) {
        set_name(entity, tag);
    }
    if let Some(ComponentValue::Nbt(data)) = stack.get(ComponentType::CUSTOM_DATA) {
        entity.base.custom_data = Some(data.0.clone());
    }
    let Entity { base, kind } = &mut *entity;
    let EntityKind::Mob(mob) = kind else {
        return;
    };
    if let Species::Rabbit(_) = mob.species {
        if let Some(variant) = choice(stack, ComponentType::RABBIT_VARIANT)
            .and_then(|at| rabbit::RabbitVariant::ALL.get(usize::from(at)))
        {
            rabbit::set_variant_named(base, mob, *variant);
        }
        return;
    }
    set_variants(mob, stack);
    // `Salmon.onSyncedDataUpdated`: the size changes the box.
    if matches!(mob.species, Species::Salmon(_)) {
        refresh_dimensions(entity);
    }
}

/// `setCustomName(name)`, with the species' override (a vindicator named "Johnny").
fn set_name(entity: &mut Entity, name: Tag) {
    if let EntityKind::Mob(mob) = &mut entity.kind
        && let Ok(component) = decode_component(&NbtOps, &name, 0)
    {
        super::kinds::set_custom_name(&mut mob.species, &component);
    }
    entity.base.custom_name = Some(name);
}

/// The value of an enum component (a declaration index; a dye's id).
fn choice(stack: &ItemStack, component: ComponentType) -> Option<u8> {
    match stack.get(component) {
        Some(ComponentValue::Enum(at)) => Some(*at),
        _ => None,
    }
}

/// The network id of a registry component.
fn reference(stack: &ItemStack, component: ComponentType) -> Option<u32> {
    match stack.get(component) {
        Some(ComponentValue::Ref(id)) => Some(*id),
        _ => None,
    }
}

/// Puts the entry a registry component names, of `registry`, into `name`.
fn set_entry(stack: &ItemStack, component: ComponentType, registry: &str, name: &mut &'static str) {
    if let Some(entry) =
        reference(stack, component).and_then(|id| plank_items::registry::entry_of(registry, id))
    {
        *name = entry;
    }
}

/// Every species' own variant components (the rabbit's apart).
#[allow(clippy::too_many_lines, reason = "one arm per species")]
fn set_variants(mob: &mut Mob, stack: &ItemStack) {
    use ComponentType as C;
    match &mut mob.species {
        Species::Chicken(data) => {
            set_entry(
                stack,
                C::CHICKEN_VARIANT,
                "minecraft:chicken_variant",
                &mut data.variant,
            );
            set_entry(
                stack,
                C::CHICKEN_SOUND_VARIANT,
                "minecraft:chicken_sound_variant",
                &mut data.sound_variant,
            );
        }
        Species::Cow(data) => {
            set_entry(
                stack,
                C::COW_VARIANT,
                "minecraft:cow_variant",
                &mut data.variant,
            );
            set_entry(
                stack,
                C::COW_SOUND_VARIANT,
                "minecraft:cow_sound_variant",
                &mut data.sound_variant,
            );
        }
        Species::Pig(data) => {
            set_entry(
                stack,
                C::PIG_VARIANT,
                "minecraft:pig_variant",
                &mut data.variant,
            );
            set_entry(
                stack,
                C::PIG_SOUND_VARIANT,
                "minecraft:pig_sound_variant",
                &mut data.sound_variant,
            );
        }
        Species::Wolf(data) => {
            set_entry(
                stack,
                C::WOLF_VARIANT,
                "minecraft:wolf_variant",
                &mut data.variant,
            );
            set_entry(
                stack,
                C::WOLF_SOUND_VARIANT,
                "minecraft:wolf_sound_variant",
                &mut data.sound_variant,
            );
            if let Some(color) = choice(stack, C::WOLF_COLLAR) {
                data.collar = color;
            }
        }
        Species::Cat(data) => {
            set_entry(
                stack,
                C::CAT_VARIANT,
                "minecraft:cat_variant",
                &mut data.variant,
            );
            set_entry(
                stack,
                C::CAT_SOUND_VARIANT,
                "minecraft:cat_sound_variant",
                &mut data.sound_variant,
            );
            if let Some(color) = choice(stack, C::CAT_COLLAR) {
                data.collar_color = color;
            }
        }
        Species::Frog(data) => {
            set_entry(
                stack,
                C::FROG_VARIANT,
                "minecraft:frog_variant",
                &mut data.variant,
            );
        }
        Species::ZombieNautilus(data) => {
            set_entry(
                stack,
                C::ZOMBIE_NAUTILUS_VARIANT,
                "minecraft:zombie_nautilus_variant",
                &mut data.variant,
            );
        }
        Species::Sheep(data) => {
            if let Some(color) = choice(stack, C::SHEEP_COLOR) {
                data.color = color;
            }
        }
        Species::Shulker(data) => {
            if let Some(color) = choice(stack, C::SHULKER_COLOR) {
                data.color = color.cast_signed();
            }
        }
        Species::Salmon(data) => {
            if let Some(size) = choice(stack, C::SALMON_SIZE) {
                data.size = SalmonSize::from_id(i32::from(size));
            }
        }
        Species::TropicalFish(data) => {
            super::kinds::tropical_fish::read_components(&mut data.variant, stack);
        }
        Species::Parrot(data) => {
            if let Some(variant) = choice(stack, C::PARROT_VARIANT) {
                data.variant = i32::from(variant);
            }
        }
        Species::Axolotl(data) => {
            if let Some(variant) = choice(stack, C::AXOLOTL_VARIANT).and_then(|at| {
                plank_items::components::scalar::AxolotlVariant::from_index(usize::from(at))
            }) {
                data.variant = variant;
            }
        }
        Species::Mooshroom(data) => {
            if let Some(variant) = choice(stack, C::MOOSHROOM_VARIANT) {
                data.variant = super::kinds::mooshroom::MooshroomVariant::by_id(i32::from(variant));
            }
        }
        Species::Fox(data) => {
            if let Some(variant) = choice(stack, C::FOX_VARIANT) {
                data.kind = super::kinds::fox::FoxType::by_id(i32::from(variant));
            }
        }
        Species::Horse(data) => {
            if let Some(color) = choice(stack, C::HORSE_VARIANT) {
                use super::kinds::horse::{packed_variant, variant_markings};
                let markings = variant_markings(data.variant.unwrap_or(0));
                data.variant = Some(packed_variant(i32::from(color), markings));
            }
        }
        Species::Llama(data) => {
            if let Some(variant) = choice(stack, C::LLAMA_VARIANT) {
                data.set_variant(i32::from(variant));
            }
        }
        Species::TraderLlama(data) => {
            if let Some(variant) = choice(stack, C::LLAMA_VARIANT) {
                data.llama.set_variant(i32::from(variant));
            }
        }
        Species::Villager(state) => {
            if let Some(kind) = reference(stack, C::VILLAGER_VARIANT) {
                state.data.villager_type = kind;
                state.finalized = true;
            }
        }
        Species::ZombieVillager(data) => {
            if let Some(kind) = reference(stack, C::VILLAGER_VARIANT) {
                data.villager.villager_type = kind;
                data.finalized = true;
            }
        }
        // `setSulfurCubeContent`: the absorbed block in the body slot, always dropped.
        Species::SulfurCube(data) => {
            if let Some(ComponentValue::SulfurCubeContent(template)) =
                stack.get(C::SULFUR_CUBE_CONTENT)
            {
                data.has_body = true;
                let slot = plank_items::components::equippable::EquipmentSlot::Body;
                mob.mob.equipment.set(slot, template.create());
                mob.mob.drop_chances.set(slot, 2.0);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_items::ItemId;
    use plank_items::components::nbt::{CustomData, TypedData};
    use plank_items::components::text::Text;
    use plank_items::registry::{EntityTypes, Ref};
    use plank_nbt::Compound;
    use plank_types::{BlockPos, Vec3};

    use super::*;
    use crate::hooks::SpawnReason;
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;

    fn egg(mob: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(
            ItemId::from_name(&format!("minecraft:{mob}_spawn_egg")).unwrap(),
            1,
        )
    }

    fn named(mob: &str, name: &str) -> ItemStack {
        let mut stack = egg(mob);
        stack.set(
            ComponentType::CUSTOM_NAME,
            ComponentValue::Text(Arc::new(Text::literal(name))),
        );
        stack
    }

    fn entry(registry: &str, name: &str) -> ComponentValue {
        ComponentValue::Ref(plank_items::registry::id_of(registry, name).unwrap())
    }

    /// A new mob of `name`, configured by `stack`.
    fn configured(name: &str, stack: &ItemStack) -> Entity {
        let mut world = MemoryWorld::new();
        let type_id = crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
        let mut entity = super::super::spawn::create(&mut world, type_id, Vec3::ZERO);
        apply_stack_config(&mut entity, dispensed(stack));
        entity
    }

    fn dispensed(stack: &ItemStack) -> Egg<'_> {
        Egg {
            stack,
            may_place_nbt: false,
        }
    }

    fn species(entity: &Entity) -> &Species {
        match &entity.kind {
            EntityKind::Mob(mob) => &mob.species,
            _ => panic!("a mob"),
        }
    }

    fn slot_value<'a>(entity: &'a Entity, key: &str) -> Option<&'a DataValue> {
        entity
            .base
            .data
            .get(index(entity.base.type_id, key).unwrap())
    }

    #[test]
    fn an_egg_name_reaches_the_mob_without_making_it_persistent() {
        let entity = configured("cow", &named("cow", "Bella"));
        let name = Tag::String("Bella".into());
        assert_eq!(entity.base.custom_name, Some(name.clone()));
        let mut payload = vec![1];
        payload.extend(plank_nbt::to_network_bytes(&name).unwrap());
        assert_eq!(
            slot_value(&entity, "DATA_CUSTOM_NAME"),
            Some(&DataValue::Encoded(payload))
        );
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("a mob");
        };
        assert!(!mob.mob.persistence_required);

        // `Vindicator.setCustomName`.
        let entity = configured("vindicator", &named("vindicator", "Johnny"));
        assert!(matches!(species(&entity), Species::Vindicator(data) if data.johnny));
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one case per species")]
    fn variant_components_set_the_species_fields() {
        let mut sheep = egg("sheep");
        sheep.set(ComponentType::SHEEP_COLOR, ComponentValue::Enum(14));
        let entity = configured("sheep", &sheep);
        assert!(matches!(species(&entity), Species::Sheep(data) if data.color == 14));

        let mut wolf = egg("wolf");
        wolf.set(ComponentType::WOLF_COLLAR, ComponentValue::Enum(3));
        wolf.set(
            ComponentType::WOLF_VARIANT,
            entry("minecraft:wolf_variant", "minecraft:snowy"),
        );
        let entity = configured("wolf", &wolf);
        assert!(matches!(
            species(&entity),
            Species::Wolf(data) if data.collar == 3 && data.variant == "minecraft:snowy"
        ));

        let mut axolotl = egg("axolotl");
        axolotl.set(ComponentType::AXOLOTL_VARIANT, ComponentValue::Enum(4));
        let entity = configured("axolotl", &axolotl);
        assert!(matches!(
            species(&entity),
            Species::Axolotl(data)
                if data.variant == plank_items::components::scalar::AxolotlVariant::Blue
        ));

        let mut rabbit_egg = egg("rabbit");
        rabbit_egg.set(ComponentType::RABBIT_VARIANT, ComponentValue::Enum(6));
        let entity = configured("rabbit", &rabbit_egg);
        // The killer bunny is named, but the name shows only when looked at.
        assert!(entity.base.custom_name.is_some());
        assert!(!entity.base.custom_name_visible);
        assert!(slot_value(&entity, "DATA_CUSTOM_NAME_VISIBLE").is_none());
        assert!(matches!(
            species(&entity),
            Species::Rabbit(data) if data.variant == rabbit::RabbitVariant::Evil
        ));
        assert!(
            entity.base.custom_name.is_some(),
            "the killer bunny is named"
        );

        let mut salmon = egg("salmon");
        salmon.set(ComponentType::SALMON_SIZE, ComponentValue::Enum(2));
        let entity = configured("salmon", &salmon);
        let small = configured("salmon", &egg("salmon"));
        assert!(entity.base.width > small.base.width);

        let mut villager = egg("villager");
        villager.set(
            ComponentType::VILLAGER_VARIANT,
            entry("minecraft:villager_type", "minecraft:taiga"),
        );
        let entity = configured("villager", &villager);
        assert!(matches!(
            species(&entity),
            Species::Villager(state)
                if state.finalized
                    && Some(state.data.villager_type)
                        == plank_items::registry::id_of(
                            "minecraft:villager_type",
                            "minecraft:taiga"
                        )
        ));

        let mut pig = egg("pig");
        pig.set(
            ComponentType::CUSTOM_DATA,
            ComponentValue::Nbt(Arc::new(CustomData(Compound::new().with("owner", "x")))),
        );
        let entity = configured("pig", &pig);
        assert_eq!(
            entity.base.custom_data,
            Some(Compound::new().with("owner", "x"))
        );
    }

    fn with_data(mob: &str, kind: &str, tag: Compound) -> ItemStack {
        let mut stack = egg(mob);
        let data = TypedData::<EntityTypes>::new(Ref::from_name(kind).unwrap(), tag);
        stack.set(
            ComponentType::ENTITY_DATA,
            ComponentValue::EntityData(Arc::new(data)),
        );
        stack
    }

    #[test]
    fn entity_data_of_the_mob_type_is_merged_over_the_mob() {
        let tag = Compound::new()
            .with("NoAI", true)
            .with("Health", 5.0_f32)
            .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]));
        let mut world = MemoryWorld::new();
        let type_id = crate::entity::types::type_id("minecraft:zombie").unwrap();
        let mut entity = super::super::spawn::create(&mut world, type_id, Vec3::new(1.5, 2.0, 3.5));
        let uuid = entity.base.uuid;
        apply_stack_config(
            &mut entity,
            dispensed(&with_data("zombie", "minecraft:zombie", tag.clone())),
        );
        assert_eq!(entity.base.uuid, uuid);
        assert_eq!(entity.base.pos, Vec3::new(1.5, 2.0, 3.5));
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("a mob");
        };
        assert!(mob.mob.no_ai);
        assert_eq!(mob.living.health, 5.0);
        // Another type's data is ignored.
        let entity = configured("cow", &with_data("cow", "minecraft:zombie", tag));
        assert!(matches!(&entity.kind, EntityKind::Mob(mob) if !mob.mob.no_ai));
    }

    #[test]
    fn the_position_in_entity_data_needs_the_place_permission() {
        let at = Tag::List(vec![Tag::Double(8.0), Tag::Double(70.0), Tag::Double(9.0)]);
        let stack = with_data("pig", "minecraft:pig", Compound::new().with("Pos", at));
        for (may_place_nbt, pos) in [
            (false, Vec3::new(1.5, 2.0, 3.5)),
            (true, Vec3::new(8.0, 70.0, 9.0)),
        ] {
            let mut world = MemoryWorld::new();
            let type_id = crate::entity::types::type_id("minecraft:pig").unwrap();
            let start = Vec3::new(1.5, 2.0, 3.5);
            let mut entity = super::super::spawn::create(&mut world, type_id, start);
            apply_stack_config(
                &mut entity,
                Egg {
                    stack: &stack,
                    may_place_nbt,
                },
            );
            assert_eq!(entity.base.pos, pos, "{may_place_nbt}");
        }
    }

    #[test]
    fn a_spawned_egg_mob_arrives_named() {
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 2;
        let type_id = crate::entity::types::type_id("minecraft:pig").unwrap();
        let id = super::super::spawn::spawn_from_egg_with_stack(
            &mut world,
            type_id,
            BlockPos::new(0, 64, 0),
            false,
            false,
            SpawnReason::SpawnerEgg,
            dispensed(&named("pig", "Bob")),
        )
        .expect("spawned");
        let entity = world.context_ref().entities.get(id).unwrap();
        assert_eq!(entity.base.custom_name, Some(Tag::String("Bob".into())));
        assert!(slot_value(entity, "DATA_CUSTOM_NAME").is_some());
    }
}
