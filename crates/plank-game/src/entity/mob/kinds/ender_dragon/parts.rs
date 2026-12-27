//! The dragon's eight child hitboxes (M11c2 MP's [`PartList`]): head 1x1, neck 3x3, body 5x3,
//! three tails 2x2, two wings 4x2, with the ids the level reserves after the dragon's.
//!
//! The parts are placed once per tick from the dragon's position, yaw, flight history and hurt
//! time (`EnderDragon.aiStep`'s `tickPart` calls are MP's [`PartList::update`]). They are never
//! saved and never tracked as entities; the store files their boxes for collisions and damage
//! routing after the parent's tick.

use plank_types::Vec3;

use crate::entity::EntityKind;
use crate::entity::multipart::{MAX_PARTS, PartAnchor, PartList, PartSpec};
use crate::world::BlockWorld;

use super::flight::{DragonFlightHistory, PartsHistory};

/// The dragon's parts in constructor order (`EnderDragon`'s sub-entities).
pub const DRAGON_PARTS: [(PartSpec, PartAnchor); MAX_PARTS] = [
    (PartSpec::new("head", 1.0, 1.0), PartAnchor::Head),
    (PartSpec::new("neck", 3.0, 3.0), PartAnchor::Neck),
    (PartSpec::new("body", 5.0, 3.0), PartAnchor::Body),
    (PartSpec::new("tail", 2.0, 2.0), PartAnchor::Tail(0)),
    (PartSpec::new("tail", 2.0, 2.0), PartAnchor::Tail(1)),
    (PartSpec::new("tail", 2.0, 2.0), PartAnchor::Tail(2)),
    (PartSpec::new("wing", 4.0, 2.0), PartAnchor::Wing(true)),
    (PartSpec::new("wing", 4.0, 2.0), PartAnchor::Wing(false)),
];

/// Creates the dragon's part list on its first tick, reserving the eight ids after it (the
/// vanilla constructor's part entities). Does nothing when it already has one; returns
/// whether it does now.
pub fn ensure(world: &mut dyn BlockWorld, id: i32) -> bool {
    let has = matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Mob(mob)) if mob.mob.parts.is_some()
    );
    if has {
        return true;
    }
    let first = world
        .context_ref()
        .entity_ids
        .reserve_ids(i32::try_from(MAX_PARTS).unwrap_or(i32::MAX));
    let list = PartList::new(first, DRAGON_PARTS);
    let Some(entity) = world.context().entities.get_mut(id) else {
        return false;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return false;
    };
    mob.mob.parts = Some(Box::new(list));
    true
}

/// Places the parts for this tick (`tickPart` calls).
#[allow(
    clippy::too_many_arguments,
    reason = "the dragon's own state as `tickPart` reads it"
)]
pub fn update(
    world: &mut dyn BlockWorld,
    id: i32,
    parent_pos: Vec3,
    yaw: f32,
    turn: f32,
    history: &DragonFlightHistory,
    sitting: bool,
    hurt_flash: i32,
) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Some(parts) = mob.mob.parts.as_deref_mut() else {
        return;
    };
    let parts_history = PartsHistory { history, sitting };
    parts.update(parent_pos, yaw, turn, &parts_history, hurt_flash);
}

/// The head's position (the phases read it for their aim).
pub fn head_pos(world: &dyn BlockWorld, id: i32) -> Option<Vec3> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    mob.mob.parts.as_ref()?.by_name("head").map(|part| part.pos)
}

/// The head hitbox's entity id (a crystal's destruction hurts it).
pub fn head_id(world: &dyn BlockWorld, id: i32) -> Option<i32> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    mob.mob.parts.as_ref()?.by_name("head").map(|part| part.id)
}

/// The box of the part hanging at `anchor`, as placed by the last [`update`] (or at the
/// origin before the first one).
pub fn box_of(
    world: &dyn BlockWorld,
    id: i32,
    anchor: PartAnchor,
) -> Option<plank_data::shapes::Aabb> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    mob.mob
        .parts
        .as_ref()?
        .parts()
        .iter()
        .find(|part| part.anchor == anchor)
        .map(|part| part.bounds)
}

/// The part boxes, for the wall check (a copy: the world is borrowed again while it runs).
pub fn boxes(world: &dyn BlockWorld, id: i32) -> Vec<[f64; 6]> {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return Vec::new();
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return Vec::new();
    };
    let Some(parts) = &mob.mob.parts else {
        return Vec::new();
    };
    parts
        .parts()
        .iter()
        .filter(|part| matches!(part.name, "head" | "neck" | "body"))
        .map(|part| part.bounds)
        .collect()
}

/// Moves every part by `delta` (the death animation climbs with the dragon): the old position
/// keeps the previous one and the box follows.
pub fn move_by(world: &mut dyn BlockWorld, id: i32, delta: Vec3) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Some(parts) = mob.mob.parts.as_deref_mut() else {
        return;
    };
    for part in parts.parts_mut() {
        part.old_pos = part.pos;
        part.pos = Vec3::new(
            part.pos.x + delta.x,
            part.pos.y + delta.y,
            part.pos.z + delta.z,
        );
        part.bounds = crate::entity::multipart::Part::box_at(part.pos, part.size);
    }
}
