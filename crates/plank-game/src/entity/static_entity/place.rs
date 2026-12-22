//! Placing static entities from items (v1.0): `HangingEntityItem` (item frames, glow item
//! frames, paintings) and `ArmorStandItem`.
//!
//! * A painting item needs a horizontal face (a frame any); the entity hangs in the block in front of
//!   it ([`hanging::Spec`]). A painting takes the placeable variant of the largest area that
//!   fits (the candidates in the tag's order, one of the equals drawn at random); none fitting
//!   consumes the click, as does an entity that cannot stay. The item's name and `entity_data`
//!   go onto the entity before the survival check, so a frame carrying `Fixed` hangs without
//!   support.
//! * An armor stand item needs any face but the bottom; the stand stands at the bottom centre
//!   of the target block, snapped onto the collision shape under it, facing the player
//!   rounded to 45 degrees, and needs a free box (no collision, no entity). It plays its
//!   placement sound and posts an entity-place event.

use plank_items::ItemStack;
use plank_nbt::Tag;
use plank_types::Vec3;

use super::{StaticKind, armor_stand, hanging};
use crate::entity::item::uuid_tag;
use crate::entity::nbt::{Decoded, decode_with};
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::{EntityRef, add_fresh_entity};
use crate::interaction::place_context::{Hand, Hit, PlaceContext, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseOutcome};
use crate::util::uuid::insecure_uuid;
use crate::world::events::SoundSource;
use crate::world::game_event::GameEvent;
use crate::world::{BlockWorld, relative};

/// What the item `stack` does on `hit`: `None` for items that place no static entity.
pub fn use_on(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    let name = stack.item().name();
    match name {
        "minecraft:item_frame" | "minecraft:glow_item_frame" | "minecraft:painting" => {
            Some(use_hanging(world, placer, stack, hit, name))
        }
        "minecraft:armor_stand" => Some(use_armor_stand(world, placer, hand, stack, hit)),
        _ => None,
    }
}

const fn success() -> UseOutcome {
    UseOutcome::of(InteractionResult::Success(SwingSource::Client))
}

/// `HangingEntityItem.useOn`.
fn use_hanging(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    stack: &mut ItemStack,
    hit: Hit,
    name: &str,
) -> UseOutcome {
    let direction = hit.face as i32;
    let block = relative(hit.pos, hit.face);
    // A painting needs a wall; a frame also hangs on floors and ceilings. Neither goes outside
    // the build height.
    let outside = block.y < world.min_y() || block.y >= world.min_y() + world.height();
    if (name == "minecraft:painting" && !hanging::is_horizontal(direction)) || outside {
        return UseOutcome::of(InteractionResult::Fail);
    }
    let (kind, entity_name) = match name {
        "minecraft:painting" => (StaticKind::Painting, "minecraft:painting"),
        "minecraft:glow_item_frame" => (StaticKind::GlowItemFrame, "minecraft:glow_item_frame"),
        _ => (StaticKind::ItemFrame, "minecraft:item_frame"),
    };
    let Some(type_id) = crate::entity::types::type_id(entity_name) else {
        return UseOutcome::of(InteractionResult::Fail);
    };
    let spec = hanging::Spec {
        kind,
        block,
        direction,
        width: 0,
        height: 0,
        has_map: false,
        fixed: false,
    };
    let mut variant: Option<String> = None;
    let mut spec = spec;
    if kind == StaticKind::Painting {
        let Some(chosen) = choose_variant(world, &spec, type_id) else {
            return UseOutcome::of(InteractionResult::Consume);
        };
        variant = Some(chosen);
        // `applyImplicitComponents`: the item's own variant wins over the drawn one.
        if let Some(own) = item_variant(stack) {
            variant = Some(own);
        }
        let size = variant_size(variant.as_deref().unwrap_or_default());
        spec.width = size.0;
        spec.height = size.1;
    }
    let mut raw = hanging::new_raw(entity_name, &spec, variant.as_deref());
    if let Some(custom) = armor_stand::custom_name_of(stack) {
        raw.insert("CustomName", custom);
    }
    // `EntityType.updateCustomEntityTag`: the item's `entity_data` (without its id, UUID and
    // position) loads into the new entity.
    if let Some(data) = entity_data_of(stack, entity_name) {
        for (key, value) in data.iter() {
            if !matches!(key, "id" | "UUID" | "Pos") {
                raw.insert(key, Tag::clone(value));
            }
        }
    }
    // The entity is created with its data applied, and only then checked:
    // `HangingEntityItem.useOn` asks `survives` (26.3) or `canBePlaced` (26.4), so a frame
    // carrying `Fixed` skips the support test (`ItemFrame.survives`).
    let Some(final_spec) = super::decode(&raw).and_then(|stored| hanging::Spec::of(&stored)) else {
        return UseOutcome::of(InteractionResult::Fail);
    };
    if !border_allows(world, &final_spec) || !hanging::survives(world, &final_spec, type_id, None) {
        return UseOutcome::of(InteractionResult::Consume);
    }
    // `playPlacementSound` and `ENTITY_PLACE` come before the entity is added.
    let pos = final_spec.centre();
    let sound = match kind {
        StaticKind::Painting => "minecraft:entity.painting.place",
        StaticKind::GlowItemFrame => "minecraft:entity.glow_item_frame.place",
        _ => "minecraft:entity.item_frame.place",
    };
    super::play_sound(world, pos, sound, SoundSource::Neutral, 1.0, 1.0);
    super::post_event(
        world,
        GameEvent::ENTITY_PLACE,
        pos,
        Some(EntityRef::Player(placer.entity_id)),
    );
    if spawn(world, raw).is_none() {
        return UseOutcome::of(InteractionResult::Fail);
    }
    stack.shrink(1);
    success()
}

/// Whether the world border allows the placement: 26.4's `HangingEntity.canBePlaced` checks
/// it for every hanging entity, 26.3's `hasLevelCollision` only when the frame is not fixed.
fn border_allows(world: &dyn BlockWorld, spec: &hanging::Spec) -> bool {
    let required =
        !spec.fixed || plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    !required || world.world_border().is_within_bounds_box(&spec.pop_box())
}

/// The variant name stored in the item's `painting/variant` component.
fn item_variant(stack: &ItemStack) -> Option<String> {
    use plank_items::components::ComponentType;
    let value = stack.get(ComponentType::PAINTING_VARIANT)?;
    match value
        .encode(ComponentType::PAINTING_VARIANT, &plank_items::ops::NbtOps)
        .ok()?
    {
        Tag::String(name) => Some(name),
        _ => None,
    }
}

/// The size of the variant `name` (`minecraft:` optional).
fn variant_size(name: &str) -> (i32, i32) {
    let Some(registry) = plank_data::registry::synced_registry("minecraft:painting_variant") else {
        return (1, 1);
    };
    let full = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    registry
        .id_of(&full)
        .and_then(|id| i32::try_from(id).ok())
        .map_or((1, 1), super::painting_variant_size)
}

/// `Painting.create`'s choice: of the `placeable` variants (in tag order) that survive on
/// the wall, those of the largest area; one of them at random.
fn choose_variant(
    world: &mut dyn BlockWorld,
    spec: &hanging::Spec,
    type_id: i32,
) -> Option<String> {
    let tag = plank_data::tags::registry_tag("minecraft:painting_variant", "minecraft:placeable")?;
    let registry = plank_data::registry::synced_registry("minecraft:painting_variant")?;
    let mut fitting: Vec<(&'static str, i32)> = Vec::new();
    for &id in tag.ids {
        let Some(variant) = registry.entry(id) else {
            continue;
        };
        let (width, height) = super::painting_variant_size(i32::try_from(id).ok()?);
        let candidate = hanging::Spec {
            width,
            height,
            ..*spec
        };
        if hanging::can_be_placed(world, &candidate, type_id, None) {
            fitting.push((variant, width * height));
        }
    }
    let largest = fitting.iter().map(|&(_, area)| area).max()?;
    fitting.retain(|&(_, area)| area >= largest);
    let pick = world
        .context()
        .entity_random
        .next_int(i32::try_from(fitting.len()).ok()?);
    fitting
        .get(usize::try_from(pick).ok()?)
        .map(|&(name, _)| name.to_owned())
}

/// Creates the entity of `raw` (its id and UUID drawn here) and adds it to the world.
pub fn spawn(world: &mut dyn BlockWorld, mut raw: plank_nbt::Compound) -> Option<i32> {
    let context = world.context();
    let uuid = insecure_uuid(&mut context.entity_random);
    raw.insert("UUID", uuid_tag(uuid));
    let Decoded::Record(mut entity) = decode_with(&raw, &mut context.entity_random) else {
        return None;
    };
    entity.base.id = context.entity_ids.next();
    entity.base.old_pos = entity.base.pos;
    Some(add_fresh_entity(world, *entity))
}

/// `ArmorStandItem.useOn`.
fn use_armor_stand(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> UseOutcome {
    if hit.face == crate::world::Direction::Down {
        return UseOutcome::of(InteractionResult::Fail);
    }
    let block = PlaceContext::new(world, placer, hand, stack, hit).clicked_pos();
    let Some(type_id) = crate::entity::types::type_id("minecraft:armor_stand") else {
        return UseOutcome::of(InteractionResult::Fail);
    };
    let (width, height) =
        crate::entity::types::info(type_id).map_or((0.5, 1.975), |i| (i.width, i.height));
    let half = f64::from(width) / 2.0;
    let bottom = Vec3::new(
        f64::from(block.x) + 0.5,
        f64::from(block.y),
        f64::from(block.z) + 0.5,
    );
    let aabb = [
        bottom.x - half,
        bottom.y,
        bottom.z - half,
        bottom.x + half,
        bottom.y + f64::from(height),
        bottom.z + half,
    ];
    if !no_collision(world, &aabb, &CollisionContext::empty()) || any_entity_in(world, &aabb) {
        return UseOutcome::of(InteractionResult::Fail);
    }
    let y = f64::from(block.y) + crate::entity::mob::spawn::egg_y_offset(world, block, true, 0.25);
    let pos = Vec3::new(bottom.x, y, bottom.z);
    let yaw = ((crate::block_entity::spawner::wrap_degrees(placer.yaw - 180.0) + 22.5) / 45.0)
        .floor()
        * 45.0;
    let raw = stand_raw(pos, yaw, stack);
    let Some(id) = spawn(world, raw) else {
        return UseOutcome::of(InteractionResult::Fail);
    };
    let at = world
        .context_ref()
        .entities
        .get(id)
        .map_or(pos, |e| e.base.pos);
    super::play_sound(
        world,
        at,
        "minecraft:entity.armor_stand.place",
        SoundSource::Blocks,
        0.75,
        0.8,
    );
    super::post_event(
        world,
        GameEvent::ENTITY_PLACE,
        at,
        Some(EntityRef::Player(placer.entity_id)),
    );
    stack.shrink(1);
    success()
}

/// The stored compound of a stand made from the item `stack` (its name and `entity_data`).
pub fn stand_raw(pos: Vec3, yaw: f32, stack: &ItemStack) -> plank_nbt::Compound {
    let mut raw = armor_stand::new_raw(pos, yaw, armor_stand::custom_name_of(stack));
    if let Some(data) = entity_data_of(stack, "minecraft:armor_stand") {
        for (key, value) in data.iter() {
            if !matches!(key, "id" | "UUID" | "Pos") {
                raw.insert(key, plank_nbt::Tag::clone(value));
            }
        }
    }
    raw
}

/// The `entity_data` component of the item, when it names the entity `entity_name`, without
/// the passenger list `Entity.load` never reads.
pub(super) fn entity_data_of(stack: &ItemStack, entity_name: &str) -> Option<plank_nbt::Compound> {
    use plank_items::components::ComponentType;
    let value = stack.get(ComponentType::ENTITY_DATA)?;
    match value
        .encode(ComponentType::ENTITY_DATA, &plank_items::ops::NbtOps)
        .ok()?
    {
        Tag::Compound(mut data) if data.string("id") == Some(entity_name) => {
            data.remove("Passengers");
            Some(data)
        }
        _ => None,
    }
}

/// Whether any entity (a player outside spectator mode included) is in `aabb`.
fn any_entity_in(world: &dyn BlockWorld, aabb: &[f64; 6]) -> bool {
    let entities = &world.context_ref().entities;
    !entities.entities_in(aabb, |_| true).is_empty()
        || entities.players_in(aabb).into_iter().any(|id| {
            world
                .players()
                .iter()
                .find(|p| p.entity_id == id)
                .is_none_or(|p| !p.spectator)
        })
}
