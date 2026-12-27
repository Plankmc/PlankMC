//! Block entities created by placement (D15): vanilla's saved key set for a fresh block
//! entity, and the placed item's components applied to it.
//!
//! A fresh vanilla block entity saves its custom fields even when they hold defaults (an
//! empty `Items` list for chests, the timers of furnaces, the two empty texts of a sign, ...).
//! `set_block` creates every new block entity with them ([`new_with_defaults`], from
//! `world::ensure_block_entity`), whatever placed the block (an item, `/setblock`, `/fill`).
//! [`default_fields`] lists them for the types a builder places; types not listed save no
//! custom field when fresh (beds, bells, banners and skulls without data, ...), and
//! spawners and vaults likewise until their ticker first runs, when their fields are
//! written. A crafter also takes the block's `triggered`, and a command block its `auto`
//! ([`new_for_block`]).
//! Furnaces, smokers, blast furnaces, brewing stands, campfires and hoppers save what Paper
//! saves (M9b design D23, spikes S1–S4): Int timers and counts, Float speed multipliers and
//! Paper's own keys, through the live store's codecs. Every block entity also saves its
//! `components` after its custom fields, an empty compound when it has none
//! (`BlockEntity.saveWithoutMetadata`, D23's amendment).
//!
//! The item's components follow `BlockItem.updateCustomBlockEntityTag` and
//! `BlockEntity.applyComponentsFromItemStack`: `block_entity_data` is merged first (op-only
//! types need a creative op), then each type takes the components it understands
//! (`CustomName`, `lock`, `Items`, `patterns`, `profile`, ...) and keeps every other added
//! component under `components`.

use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;
use plank_world::BlockEntity;

use crate::block_entity::brewing::{self, BrewingLive};
use crate::block_entity::campfire::CampfireLive;
use crate::block_entity::furnace::{self, FurnaceLive};
use crate::block_entity::hopper::HopperLive;

/// The registry name of a block entity type id.
pub fn kind_name(kind: u32) -> &'static str {
    plank_data::registry::static_registry("minecraft:block_entity_type")
        .and_then(|r| r.entry(kind))
        .unwrap_or("")
}

const CONTAINERS: [&str; 6] = [
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:barrel",
    "minecraft:dispenser",
    "minecraft:dropper",
    "minecraft:hopper",
];

const FURNACES: [&str; 3] = [
    "minecraft:furnace",
    "minecraft:smoker",
    "minecraft:blast_furnace",
];

/// The key of a block entity's components (`BlockEntity.saveWithoutMetadata`).
pub const COMPONENTS: &str = "components";

/// The custom fields a fresh block entity of type `kind` saves, then its empty `components`
/// (before `id`, `x`, `y`, `z`).
pub fn default_fields(kind: u32) -> Compound {
    let name = kind_name(kind);
    let mut c = Compound::new();
    let empty_list = || Tag::List(Vec::new());
    match name {
        "minecraft:sign" | "minecraft:hanging_sign" => {
            c = crate::blocks::sign::empty_sign_fields();
        }
        n if CONTAINERS.contains(&n) || n.ends_with("copper_chest") => {
            c.insert("Items", empty_list());
            if n == "minecraft:hopper" {
                HopperLive::default().encode(&mut c);
            }
        }
        n if FURNACES.contains(&n) => {
            // `saveAdditional`'s order: the timers, the speed, `Items`, `RecipesUsed`, then
            // Paper's multiplier (spike S2).
            let fresh = FurnaceLive::default();
            c.insert(furnace::COOKING_TIMER, Tag::Int(fresh.cooking_timer));
            c.insert(
                furnace::COOKING_TOTAL_TIME,
                Tag::Int(fresh.cooking_total_time),
            );
            c.insert(
                furnace::LIT_TIME_REMAINING,
                Tag::Int(fresh.lit_time_remaining),
            );
            c.insert(furnace::LIT_TOTAL_TIME, Tag::Int(fresh.lit_total_time));
            c.insert(
                furnace::SPEED_MULTIPLIER,
                Tag::Float(fresh.speed_multiplier),
            );
            c.insert("Items", empty_list());
            fresh.encode(&mut c);
        }
        "minecraft:brewing_stand" => {
            // `saveAdditional`'s order (spike S4): a fresh stand's totals are 0.
            let fresh = BrewingLive::default();
            c.insert(brewing::BREW_TIME, Tag::Int(fresh.brew_time));
            c.insert(brewing::TOTAL_BREW_TIME, Tag::Int(fresh.total_brew_time));
            c.insert("Items", empty_list());
            fresh.encode(&mut c);
        }
        "minecraft:campfire" => {
            // Spike S3: `Items` even when empty, the two arrays and Paper's `StopCooking`.
            if CampfireLive::default().encode(&mut c).is_err() {
                c.insert("Items", empty_list());
            }
        }
        "minecraft:beehive" => {
            c.insert("bees", empty_list());
        }
        "minecraft:chiseled_bookshelf" => {
            c.insert("Items", empty_list());
            c.insert("last_interacted_slot", Tag::Int(-1));
        }
        "minecraft:shelf" => {
            // `ShelfBlockEntity.saveAdditional`: `Items` even when empty, then the alignment.
            c.insert("Items", empty_list());
            c.insert("align_items_to_bottom", Tag::Byte(0));
        }
        "minecraft:comparator" => {
            c.insert("OutputSignal", Tag::Int(0));
        }
        "minecraft:potent_sulfur" => {
            // No eruption is counted down yet.
            c.insert("countdown", Tag::Int(-1));
        }
        "minecraft:beacon" => {
            c.insert("Levels", Tag::Int(0));
            // Paper's custom beacon range, saved always (`-1` for the vanilla range).
            c.insert("Paper.Range", Tag::Double(-1.0));
        }
        "minecraft:crafter" => {
            c = crate::redstone::crafter::fresh_fields(false);
        }
        "minecraft:command_block" => {
            // `newBlockEntity` sets `auto` from the block; [`new_for_block`] puts the
            // block's own value back (here: not automatic).
            c = crate::blocks::command_block::Fields::fresh_fields(false);
        }
        "minecraft:structure_block" => {
            // `newBlockEntity` sets the mode from the block; [`new_for_block`] puts the
            // block's own mode back (here: the default state's LOAD).
            c = crate::blocks::structure_block::Fields::fresh_fields(
                crate::blocks::structure_block::Mode::Load,
            );
        }
        "minecraft:jigsaw" => {
            c = crate::blocks::jigsaw_block::Fields::fresh_fields();
        }
        "minecraft:sculk_sensor"
        | "minecraft:calibrated_sculk_sensor"
        | "minecraft:sculk_shrieker"
        | "minecraft:sculk_catalyst" => {
            crate::block_entity::sculk::default_fields(&mut c, name);
        }
        _ => {}
    }
    c.insert(COMPONENTS, Tag::Compound(Compound::new()));
    c
}

/// A new block entity of type `kind` at `pos`, with its default fields
/// ([`default_fields`]) followed by the metadata keys.
pub fn new_with_defaults(kind: u32, x: i32, y: i32, z: i32) -> Option<BlockEntity> {
    let metadata = BlockEntity::new_at(kind, x, y, z)?;
    let mut nbt = default_fields(kind);
    for (key, value) in metadata.nbt.iter() {
        nbt.insert(key, value.clone());
    }
    Some(BlockEntity { kind, nbt })
}

/// [`new_with_defaults`] for the block entity a block change to `state` creates at `pos`
/// (`EntityBlock.newBlockEntity`): a crafter also takes the block's `triggered`, a
/// command block its `auto` (the chain block is automatic), and a structure block
/// its `mode`.
pub fn new_for_block(kind: u32, state: u16, pos: BlockPos) -> Option<BlockEntity> {
    let mut entity = new_with_defaults(kind, pos.x, pos.y, pos.z)?;
    if kind_name(kind) == "minecraft:crafter" {
        let triggered = crate::blocks::families::state::get_bool(state, "triggered");
        for (key, value) in crate::redstone::crafter::fresh_fields(triggered).iter() {
            entity.nbt.insert(key, value.clone());
        }
    }
    if kind_name(kind) == "minecraft:command_block"
        && crate::blocks::command_block::automatic_of(state)
    {
        entity.nbt.insert("auto", Tag::Byte(1));
    }
    if kind_name(kind) == "minecraft:structure_block" {
        let mode = crate::blocks::structure_block::mode_of(state);
        entity
            .nbt
            .insert("mode", Tag::String(mode.legacy_name().to_owned()));
    }
    Some(entity)
}

/// Adds the default fields to a block entity that has only its metadata keys (one built by
/// `BlockEntity::new_at`); any other block entity is left as it is.
pub fn fill_defaults(entity: &mut BlockEntity) {
    let fresh = entity
        .nbt
        .iter()
        .all(|(key, _)| matches!(key, "id" | "x" | "y" | "z"));
    if fresh {
        let mut nbt = default_fields(entity.kind);
        for (key, value) in entity.nbt.iter() {
            nbt.insert(key, value.clone());
        }
        entity.nbt = nbt;
    }
}

/// Block entity types whose `block_entity_data` only creative ops may place
/// (`BlockEntityType.onlyOpCanSetNbt`).
const OP_ONLY: [&str; 10] = [
    "minecraft:sign",
    "minecraft:hanging_sign",
    "minecraft:mob_spawner",
    "minecraft:command_block",
    "minecraft:lectern",
    "minecraft:structure_block",
    "minecraft:jigsaw",
    "minecraft:trial_spawner",
    "minecraft:test_block",
    "minecraft:test_instance_block",
];

/// `BlockItem.updateCustomBlockEntityTag`: merges the stack's `block_entity_data` into the
/// block entity when its type matches (and, for op-only types, `may_set_op_data`). Returns
/// whether the data changed the block entity.
pub fn apply_block_entity_data(
    entity: &mut BlockEntity,
    stack: &ItemStack,
    may_set_op_data: bool,
) -> bool {
    let Some(ComponentValue::BlockEntityData(data)) = stack.get(ComponentType::BLOCK_ENTITY_DATA)
    else {
        return false;
    };
    if data.kind.id() != entity.kind {
        return false;
    }
    if OP_ONLY.contains(&kind_name(entity.kind)) && !may_set_op_data {
        return false;
    }
    let before = entity.nbt.clone();
    for (key, value) in data.tag.iter() {
        if matches!(key, "id" | "x" | "y" | "z") {
            continue;
        }
        merge_into(&mut entity.nbt, key, value);
    }
    entity.nbt != before
}

/// `CompoundTag.merge` of one entry: compounds merge recursively, anything else replaces.
fn merge_into(target: &mut Compound, key: &str, value: &Tag) {
    match (target.compound_mut(key), value) {
        (Some(existing), Tag::Compound(incoming)) => {
            for (k, v) in incoming.iter() {
                merge_into(existing, k, v);
            }
        }
        _ => {
            target.insert(key, value.clone());
        }
    }
}

/// `SignBlockEntity.applyImplicitComponents`: both sides' text (the stored form of a side is
/// the component's own codec) and the waxed marker.
fn apply_sign_component(entity: &mut BlockEntity, key: &str, value: &Tag) {
    match key {
        "minecraft:sign_text_front" => entity.nbt.insert("front_text", value.clone()),
        "minecraft:sign_text_back" => entity.nbt.insert("back_text", value.clone()),
        _ => entity.nbt.insert("is_waxed", Tag::Byte(1)),
    };
}

/// `BlockEntity.applyComponentsFromItemStack`: the components the type understands become
/// its fields; every other added component (except `block_entity_data` and `block_state`) is
/// kept under `components`.
pub fn apply_components(entity: &mut BlockEntity, stack: &ItemStack) {
    let kind = kind_name(entity.kind);
    let pot = kind == "minecraft:decorated_pot";
    if pot {
        apply_pot_decorations(entity, stack);
    }
    let Ok(item) = stack.to_nbt() else {
        return;
    };
    let Some(components) = item.compound("components") else {
        return;
    };
    let container = CONTAINERS.contains(&kind)
        || FURNACES.contains(&kind)
        || kind.ends_with("copper_chest")
        || matches!(
            kind,
            "minecraft:brewing_stand" | "minecraft:shulker_box" | "minecraft:crafter"
        );
    let nameable = container
        || matches!(
            kind,
            "minecraft:banner"
                | "minecraft:beacon"
                | "minecraft:enchanting_table"
                | "minecraft:command_block"
                | "minecraft:skull"
        );
    // The containers that can fill from a loot table (`RandomizableContainerBlockEntity`):
    // every one but the furnaces and the brewing stand.
    let randomizable = container && !FURNACES.contains(&kind) && kind != "minecraft:brewing_stand";
    let mut kept = Compound::new();
    for (key, value) in components.iter() {
        if key.starts_with('!') {
            continue;
        }
        let taken = match key {
            "minecraft:block_entity_data" | "minecraft:block_state" => true,
            "minecraft:custom_name" if nameable => {
                entity.nbt.insert(name_key(kind), value.clone());
                true
            }
            "minecraft:lock" if container || kind == "minecraft:beacon" => {
                entity.nbt.insert("lock", value.clone());
                true
            }
            "minecraft:container"
                if container
                    || matches!(
                        kind,
                        "minecraft:campfire" | "minecraft:chiseled_bookshelf" | "minecraft:shelf"
                    ) =>
            {
                entity.nbt.insert("Items", container_items(stack));
                true
            }
            "minecraft:container" if pot => {
                apply_pot_item(entity, stack);
                true
            }
            "minecraft:container_loot" if randomizable => {
                apply_loot_table(entity, value);
                true
            }
            "minecraft:banner_patterns" if kind == "minecraft:banner" => {
                entity.nbt.insert("patterns", value.clone());
                true
            }
            "minecraft:profile" | "minecraft:note_block_sound" if kind == "minecraft:skull" => {
                let field = key.strip_prefix("minecraft:").unwrap_or(key);
                entity.nbt.insert(field, value.clone());
                true
            }
            "minecraft:sign_text_front" | "minecraft:sign_text_back" | "minecraft:waxed"
                if matches!(kind, "minecraft:sign" | "minecraft:hanging_sign") =>
            {
                apply_sign_component(entity, key, value);
                true
            }
            "minecraft:bees" if kind == "minecraft:beehive" => {
                entity.nbt.insert("bees", value.clone());
                true
            }
            // Read from the whole stack by [`apply_pot_decorations`].
            "minecraft:pot_decorations" => pot,
            _ => false,
        };
        if !taken {
            kept.insert(key, value.clone());
        }
    }
    if !kept.is_empty() {
        entity.nbt.insert("components", Tag::Compound(kept));
    }
}

/// The pot's item and sherds come from the components alone, the item's default ones too
/// (`applyImplicitComponents` reads the whole stack): a plain pot is made of four bricks.
/// A pot without any decoration saves no `sherds`. It is the only item whose default for
/// a component a block entity reads has content.
fn apply_pot_decorations(entity: &mut BlockEntity, stack: &ItemStack) {
    entity.nbt.remove("item");
    entity.nbt.remove("sherds");
    if let Some(value @ ComponentValue::PotDecorations(sides)) =
        stack.get(ComponentType::POT_DECORATIONS)
        && [&sides.back, &sides.left, &sides.right, &sides.front]
            .iter()
            .any(|side| side.is_some())
        && let Ok(sherds) = value.encode(ComponentType::POT_DECORATIONS, &NbtOps)
    {
        entity.nbt.insert("sherds", sherds);
    }
}

/// The key a nameable block entity saves its name under: a skull's is its component's.
fn name_key(kind: &str) -> &'static str {
    if kind == "minecraft:skull" {
        "custom_name"
    } else {
        "CustomName"
    }
}

/// `DecoratedPotBlockEntity.applyImplicitComponents`: the item is slot 0 of `container`.
fn apply_pot_item(entity: &mut BlockEntity, stack: &ItemStack) {
    if let Some(ComponentValue::Container(contents)) = stack.get(ComponentType::CONTAINER)
        && let Some(Some(first)) = contents.items.first()
        && let Ok(nbt) = first.create().to_nbt()
    {
        entity.nbt.insert("item", Tag::Compound(nbt));
    }
}

/// The `LootTable` and `LootTableSeed` of a stored `container_loot` component.
fn apply_loot_table(entity: &mut BlockEntity, value: &Tag) {
    let Tag::Compound(loot) = value else {
        return;
    };
    if let Some(table) = loot.get("loot_table") {
        entity.nbt.insert("LootTable", table.clone());
    }
    if let Some(seed) = loot.get("seed")
        && *seed != Tag::Long(0)
    {
        entity.nbt.insert("LootTableSeed", seed.clone());
    }
}

/// The `Items` list of a stack's `container` component (`ContainerHelper.saveAllItems`):
/// each filled slot's stack with its `Slot` byte.
fn container_items(stack: &ItemStack) -> Tag {
    let Some(ComponentValue::Container(contents)) = stack.get(ComponentType::CONTAINER) else {
        return Tag::List(Vec::new());
    };
    let mut items = Vec::new();
    for (slot, template) in contents.items.iter().enumerate() {
        let (Some(template), Ok(slot)) = (template, i8::try_from(slot)) else {
            continue;
        };
        if let Ok(mut nbt) = template.create().to_nbt() {
            nbt.insert("Slot", Tag::Byte(slot));
            items.push(Tag::Compound(nbt));
        }
    }
    Tag::List(items)
}

/// `BlockEntity.collectImplicitComponents` for a clone stack (`BlockState.getCloneItemStack`
/// without the data modifier): a banner's item keeps what its block entity collects, its
/// patterns and its custom name (`AbstractBannerBlock.getCloneItemStack` returns
/// `BannerBlockEntity.getItem`, which applies them). Every other block entity's item is the
/// block's plain one.
pub fn apply_implicit_components(entity: &BlockEntity, stack: &mut ItemStack) {
    if kind_name(entity.kind) != "minecraft:banner" {
        return;
    }
    for (ty, value) in crate::loot::components::block_entity_components(entity) {
        stack.set(ty, value);
    }
}
