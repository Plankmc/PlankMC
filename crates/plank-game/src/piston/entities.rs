//! Pistons moving entities (M10 design D40): `PistonMovingBlockEntity.moveCollidedEntities`
//! and `moveStuckEntities`, called from the moving piston's tick with the progress it is about
//! to reach (before the progress changes).
//!
//! * **Collided entities.** The moving block's collision shape (the piston head for a
//!   retracting base's own part) at the current progress, swept by the progress delta along
//!   the movement direction, finds the entities in the index's order. Each entity whose push
//!   reaction is not "ignore" (flying or spectating players, marker armor stands, area effect
//!   clouds, ominous item spawners, displays, interactions, markers) is moved by the
//!   largest overlap of its box with a swept box (at most the delta) plus 0.01; a moving slime
//!   block first sets the entity's motion on the movement axis to the direction's step
//!   (players skip slime: their client launches them). A retracting base's own part then pulls
//!   an entity out of the base's block when it is caught in it.
//! * **Stuck entities.** A moving honey block moving sideways drags the entities on the ground
//!   standing on it (supported by the moving block, or with their position inside the box
//!   above it, up to 1.5 blocks) by the progress delta.
//! * **Block-attached entities** (cushions, frames, paintings, leash knots) do not move:
//!   `BlockAttachedEntity.move` breaks them with their drop. A fixed frame stays.
//! * **Stands without physics** (no gravity) are moved straight, with no collision and no
//!   block effects (`noPhysics`).
//! * **One move** (`moveEntityByPiston`): `Entity.move` with the piston mover (the ±0.51 clamp
//!   per tick, [`crate::entity::physics::movement`]) while the moving pistons of the movement
//!   direction lose their moved shape (vanilla's `NOCLIP`, read by
//!   [`crate::entity::physics::shapes`] through [`no_clip`]), then the block contact pass over
//!   that move alone, whose recorded movement is dropped afterwards; Paper's activation
//!   keep-alive marks the entity active for the next ticks. A player's move is a request to
//!   the application ([`EntityEvent::PlayerMove`]): its position and contact are the
//!   application's.

use std::cell::Cell;

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::moving::MovingPiston;
use crate::blocks::families::state::{get_dir, name, with_bool, with_dir};
use crate::entity::activation::SLIME_KEEP_ALIVE;
use crate::entity::events::EntityEvent;
use crate::entity::index::IndexEntry;
use crate::entity::physics::collide::strict_intersects;
use crate::entity::physics::movement::{MoverType, move_entity};
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::entity::static_entity::{self, StaticKind, armor_stand, cushion, hanging};
use crate::entity::{EntityKind, EntityRef};
use crate::world::events::SoundSource;
use crate::world::{BlockWorld, Direction};

thread_local! {
    /// `PistonMovingBlockEntity.NOCLIP`: the direction a piston is pushing entities in, while
    /// it moves one.
    static NO_CLIP: Cell<Option<Direction>> = const { Cell::new(None) };
}

/// The direction a piston is pushing entities in right now (`NOCLIP.get()`): a moving piston
/// of that movement direction that has not landed collides only with its base part.
pub fn no_clip() -> Option<Direction> {
    NO_CLIP.with(Cell::get)
}

/// A direction's unit step as floats.
const fn step(direction: Direction) -> [f32; 3] {
    match direction {
        Direction::Down => [0.0, -1.0, 0.0],
        Direction::Up => [0.0, 1.0, 0.0],
        Direction::North => [0.0, 0.0, -1.0],
        Direction::South => [0.0, 0.0, 1.0],
        Direction::West => [-1.0, 0.0, 0.0],
        Direction::East => [1.0, 0.0, 0.0],
    }
}

/// Whether a direction points towards the positive end of its axis.
const fn positive(direction: Direction) -> bool {
    matches!(
        direction,
        Direction::Up | Direction::South | Direction::East
    )
}

/// The axis index of a direction (X 0, Y 1, Z 2).
const fn axis(direction: Direction) -> usize {
    match direction {
        Direction::West | Direction::East => 0,
        Direction::Down | Direction::Up => 1,
        Direction::North | Direction::South => 2,
    }
}

/// `getExtendedProgress(progress)`.
fn extended_progress(piston: &MovingPiston, progress: f32) -> f32 {
    if piston.extending {
        progress - 1.0
    } else {
        1.0 - progress
    }
}

/// `moveByPositionAndProgress(pos, box, piston)`: a relative box at `pos`, offset by the
/// remaining extension at the piston's current progress.
fn move_by_position_and_progress(pos: BlockPos, aabb: &Aabb, piston: &MovingPiston) -> Aabb {
    let extended = extended_progress(piston, piston.progress);
    let s = step(piston.direction);
    let d = [
        f64::from(pos.x) + f64::from(extended * s[0]),
        f64::from(pos.y) + f64::from(extended * s[1]),
        f64::from(pos.z) + f64::from(extended * s[2]),
    ];
    [
        aabb[0] + d[0],
        aabb[1] + d[1],
        aabb[2] + d[2],
        aabb[3] + d[0],
        aabb[4] + d[1],
        aabb[5] + d[2],
    ]
}

/// `PistonMath.getMovementArea(bounds, direction, delta)`: the slab the box's leading face
/// sweeps.
fn movement_area(bounds: &Aabb, direction: Direction, delta: f64) -> Aabb {
    let d = if positive(direction) { delta } else { -delta };
    let (low, high) = (d.min(0.0), d.max(0.0));
    let a = axis(direction);
    let mut area = *bounds;
    let face = if positive(direction) {
        bounds[a + 3]
    } else {
        bounds[a]
    };
    area[a] = face + low;
    area[a + 3] = face + high;
    area
}

/// `AABB.minmax`: the union's bounds.
fn minmax(a: &Aabb, b: &Aabb) -> Aabb {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].min(b[2]),
        a[3].max(b[3]),
        a[4].max(b[4]),
        a[5].max(b[5]),
    ]
}

/// The bounds of a non-empty shape.
fn bounds(shape: &[Aabb]) -> Aabb {
    shape
        .iter()
        .skip(1)
        .fold(shape[0], |acc, b| minmax(&acc, b))
}

/// `getMovement(area, direction, entityBox)`: how far the entity's box is inside the swept
/// area along the movement.
fn get_movement(area: &Aabb, direction: Direction, entity: &Aabb) -> f64 {
    match direction {
        Direction::East => area[3] - entity[0],
        Direction::West => entity[3] - area[0],
        Direction::Up => area[4] - entity[1],
        Direction::Down => entity[4] - area[1],
        Direction::South => area[5] - entity[2],
        Direction::North => entity[5] - area[2],
    }
}

/// `getCollisionRelatedBlockState`: the piston head (short past a quarter, sticky for a sticky
/// base) for a retracting base's own part, else the moved state.
fn collision_related_state(piston: &MovingPiston) -> u16 {
    let moved = piston.moved_state;
    let base = name(moved);
    if piston.extending
        || !piston.source
        || !matches!(base, "minecraft:piston" | "minecraft:sticky_piston")
    {
        return moved;
    }
    let Some(head) = plank_data::blocks::default_state("minecraft:piston_head") else {
        return moved;
    };
    let head = with_bool(head, "short", piston.progress > 0.25);
    let kind = if base == "minecraft:sticky_piston" {
        "sticky"
    } else {
        "normal"
    };
    let head = crate::blocks::families::state::with(head, "type", kind);
    with_dir(
        head,
        "facing",
        get_dir(moved, "facing").unwrap_or(piston.direction),
    )
}

/// The relative collision shape of `state` at `pos` (`getCollisionShape(level, pos)`, the
/// empty context).
fn shape_of(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> Vec<Aabb> {
    collision_shape_for(world, state, pos, &CollisionContext::empty()).into_owned()
}

/// The facts of a player in the level.
fn player_facts(world: &dyn BlockWorld, id: i32) -> Option<crate::world::PlayerFacts> {
    world.players().iter().find(|f| f.entity_id == id).copied()
}

/// `getPistonPushReaction() == IGNORE`: flying or spectating players, marker armor stands,
/// area effect clouds, ominous item spawners, displays, interactions and markers; every other
/// stored kind is pushed normally. A gone entity is ignored.
pub fn ignores_push(world: &dyn BlockWorld, entry: IndexEntry) -> bool {
    match entry {
        IndexEntry::Player(id) => {
            player_facts(world, id).is_none_or(|f| f.creative_flying || f.spectator)
        }
        IndexEntry::Entity(id) => world.context_ref().entities.get(id).is_none_or(|e| {
            let ignored = match &e.kind {
                EntityKind::Static(stored) => {
                    armor_stand::is_armor_stand(e) && armor_stand::is_marker(&stored.raw)
                }
                EntityKind::AreaEffectCloud(_)
                | EntityKind::OminousItemSpawner(_)
                | EntityKind::Display(_)
                | EntityKind::Interaction(_)
                | EntityKind::Marker => true,
                _ => false,
            };
            ignored || !e.base.is_alive()
        }),
    }
}

/// Whether `id` is an armor stand without physics (`noPhysics`: without gravity or a marker).
fn moves_through_blocks(world: &dyn BlockWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some_and(|e| {
        matches!(&e.kind, EntityKind::Static(stored)
            if armor_stand::is_armor_stand(e) && !armor_stand::has_physics(e, &stored.raw))
    })
}

/// `BlockAttachedEntity.move` of the entity `id`: killed, then its drop (a leash knot only
/// sounds; the mobs it held drop their leads with their own next tick). A fixed frame's `move`
/// does nothing. Whether `id` is block-attached.
fn break_attached(world: &mut dyn BlockWorld, id: i32) -> bool {
    let Some(snapshot) = world.context_ref().entities.get(id) else {
        return false;
    };
    let EntityKind::Static(stored) = &snapshot.kind else {
        return false;
    };
    let kind = stored.kind();
    if !kind.is_some_and(StaticKind::is_block_attached) {
        return false;
    }
    if stored.is_fixed() {
        return true;
    }
    let snapshot = snapshot.clone();
    hanging::kill(world, id, None);
    match kind {
        Some(StaticKind::Cushion) => {
            cushion::drop_item(world, &snapshot, None);
        }
        Some(StaticKind::LeashKnot) => {
            if !snapshot.base.silent {
                static_entity::play_sound(
                    world,
                    snapshot.base.pos,
                    "minecraft:item.lead.untied",
                    SoundSource::Neutral,
                    1.0,
                    1.0,
                );
            }
        }
        _ => hanging::drop_item(world, &snapshot, None),
    }
    true
}

/// The entry's current box (a player's from its facts).
pub fn box_of(world: &dyn BlockWorld, entry: IndexEntry) -> Option<Aabb> {
    match entry {
        IndexEntry::Player(id) => player_facts(world, id).map(|f| f.bounding_box),
        IndexEntry::Entity(id) => world
            .context_ref()
            .entities
            .get(id)
            .map(crate::entity::Entity::bounding_box),
    }
}

/// `Entity.move(mover, delta)` of a stored entity, or the request to move a player (the
/// application applies it). A piston move keeps the stored entity active (Paper).
pub fn move_entry(world: &mut dyn BlockWorld, entry: IndexEntry, mover: MoverType, delta: Vec3) {
    match entry {
        IndexEntry::Entity(id) => {
            if delta != Vec3::default() && break_attached(world, id) {
                return;
            }
            if mover == MoverType::Piston {
                world.context().entities.activation.keep_alive(id);
            }
            if moves_through_blocks(world.as_dyn(), id) {
                let entities = &mut world.context().entities;
                if let Some(entity) = entities.get_mut(id) {
                    let pos = entity.base.pos;
                    entity.base.pos = Vec3::new(pos.x + delta.x, pos.y + delta.y, pos.z + delta.z);
                }
                entities.moved(id);
                return;
            }
            move_entity(world, id, mover, delta);
        }
        IndexEntry::Player(id) => {
            world
                .context()
                .events
                .entities
                .push(EntityEvent::PlayerMove {
                    target: id,
                    mover,
                    delta,
                });
        }
    }
}

/// `moveEntityByPiston(direction, entity, distance, movementDirection)`; see the module
/// documentation.
fn move_entity_by_piston(
    world: &mut dyn BlockWorld,
    direction: Direction,
    entry: IndexEntry,
    distance: f64,
    movement_direction: Direction,
) {
    let s = step(movement_direction);
    let delta = Vec3::new(
        distance * f64::from(s[0]),
        distance * f64::from(s[1]),
        distance * f64::from(s[2]),
    );
    let previous = NO_CLIP.with(|cell| cell.replace(Some(direction)));
    let before = match entry {
        IndexEntry::Entity(id) if !moves_through_blocks(world.as_dyn(), id) => {
            world.context_ref().entities.get(id).map(|e| e.base.pos)
        }
        _ => None,
    };
    move_entry(world, entry, MoverType::Piston, delta);
    if let (IndexEntry::Entity(id), Some(from)) = (entry, before)
        && let Some(to) = world.context_ref().entities.get(id).map(|e| e.base.pos)
    {
        crate::entity::physics::inside::apply_effects_from_blocks(
            world,
            EntityRef::Stored(id),
            &[(from, to)],
        );
        // `removeLatestMovementRecording`.
        if let Some(entity) = world.context().entities.get_mut(id) {
            entity.base.physics.movements.pop();
        }
    }
    NO_CLIP.with(|cell| cell.set(previous));
}

/// `moveCollidedEntities`: the entities in the moving block's swept shape are pushed (or
/// pulled by a retracting head); see the module documentation.
pub fn move_collided_entities(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    progress: f32,
    piston: &MovingPiston,
) {
    let direction = piston.push_direction();
    let delta_progress = f64::from(progress - piston.progress);
    let state = collision_related_state(piston);
    let shape = shape_of(world.as_dyn(), state, pos);
    if shape.is_empty() {
        return;
    }
    let moved_bounds = move_by_position_and_progress(pos, &bounds(&shape), piston);
    let area = minmax(
        &movement_area(&moved_bounds, direction, delta_progress),
        &moved_bounds,
    );
    let entries = world.context_ref().entities.query(&area, |_| true);
    let slime = name(piston.moved_state) == "minecraft:slime_block";
    for entry in entries {
        if ignores_push(world.as_dyn(), entry) {
            continue;
        }
        if slime {
            let IndexEntry::Entity(id) = entry else {
                // Players launch themselves on their client.
                continue;
            };
            if let Some(entity) = world.context().entities.get_mut(id) {
                let s = step(direction);
                let motion = &mut entity.base.motion;
                match axis(direction) {
                    0 => motion.x = f64::from(s[0]),
                    1 => motion.y = f64::from(s[1]),
                    _ => motion.z = f64::from(s[2]),
                }
            }
            world
                .context()
                .entities
                .activation
                .keep_alive_for(id, SLIME_KEEP_ALIVE);
        }
        let Some(entity_box) = box_of(world.as_dyn(), entry) else {
            continue;
        };
        let mut movement: f64 = 0.0;
        for aabb in &shape {
            let swept = movement_area(
                &move_by_position_and_progress(pos, aabb, piston),
                direction,
                delta_progress,
            );
            if strict_intersects(&swept, &entity_box) {
                movement = movement.max(get_movement(&swept, direction, &entity_box));
                if movement >= delta_progress {
                    break;
                }
            }
        }
        #[allow(
            clippy::neg_cmp_op_on_partial_ord,
            reason = "vanilla's `!(movement <= 0)`"
        )]
        if !(movement <= 0.0) {
            let distance = movement.min(delta_progress) + 0.01;
            move_entity_by_piston(world, direction, entry, distance, direction);
            if !piston.extending && piston.source {
                fix_entity_within_piston_base(world, pos, entry, direction, delta_progress);
            }
        }
    }
}

/// `fixEntityWithinPistonBase`: an entity caught in the base's block by a retracting head is
/// moved back out against the movement.
fn fix_entity_within_piston_base(
    world: &mut dyn BlockWorld,
    base_pos: BlockPos,
    trapped_entry: IndexEntry,
    piston_direction: Direction,
    progress_delta: f64,
) {
    let Some(trapped_box) = box_of(world.as_dyn(), trapped_entry) else {
        return;
    };
    let base_block_box: Aabb = [
        f64::from(base_pos.x),
        f64::from(base_pos.y),
        f64::from(base_pos.z),
        f64::from(base_pos.x) + 1.0,
        f64::from(base_pos.y) + 1.0,
        f64::from(base_pos.z) + 1.0,
    ];
    if !strict_intersects(&trapped_box, &base_block_box) {
        return;
    }
    let against_push = piston_direction.opposite();
    // The shared part of the trapped box matters next to the whole box below.
    let shared_box = intersection(&trapped_box, &base_block_box);
    // The nudge: every distance below is measured a hair past the contact it came from.
    let nudge = 0.01;
    let escape_for =
        |box_from: &Aabb| get_movement(&base_block_box, against_push, box_from) + nudge;
    let mut trapped_escape = escape_for(&trapped_box);
    let shared_escape = escape_for(&shared_box);
    if (trapped_escape - shared_escape).abs() < nudge {
        trapped_escape = trapped_escape.min(progress_delta) + nudge;
        move_entity_by_piston(
            world,
            piston_direction,
            trapped_entry,
            trapped_escape,
            against_push,
        );
    }
}

/// `AABB.intersect`.
fn intersection(a: &Aabb, b: &Aabb) -> Aabb {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].max(b[2]),
        a[3].min(b[3]),
        a[4].min(b[4]),
        a[5].min(b[5]),
    ]
}

/// The box above a moving honey block that drags entities (`(0, top, 0)` to `(1, 1.5 + 1e-6,
/// 1)` at the current progress).
const STUCK_TOP: f64 = 1.500_001_000_000_000_1;

/// `moveStuckEntities`: entities on a moving honey block ride along sideways; see the module
/// documentation.
pub fn move_stuck_entities(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    progress: f32,
    piston: &MovingPiston,
) {
    if name(piston.moved_state) != "minecraft:honey_block" {
        return;
    }
    let direction = piston.push_direction();
    if axis(direction) == 1 {
        return;
    }
    let top = shape_of(world.as_dyn(), piston.moved_state, pos)
        .iter()
        .map(|b| b[4])
        .fold(f64::NEG_INFINITY, f64::max);
    if !top.is_finite() {
        return;
    }
    let area = move_by_position_and_progress(pos, &[0.0, top, 0.0, 1.0, STUCK_TOP, 1.0], piston);
    let delta_progress = f64::from(progress - piston.progress);
    let entries = world.context_ref().entities.query(&area, |entry| {
        matches_sticky_criteria(world.as_dyn(), &area, entry, pos)
    });
    for entry in entries {
        move_entity_by_piston(world, direction, entry, delta_progress, direction);
    }
}

/// `matchesStickyCritera`: pushed normally, on the ground, and supported by the moving block
/// or standing with its position inside the box.
fn matches_sticky_criteria(
    world: &dyn BlockWorld,
    area: &Aabb,
    entry: IndexEntry,
    pos: BlockPos,
) -> bool {
    if ignores_push(world, entry) {
        return false;
    }
    let (on_ground, supported, at) = match entry {
        IndexEntry::Player(id) => match player_facts(world, id) {
            Some(facts) => (facts.on_ground, false, facts.feet),
            None => return false,
        },
        IndexEntry::Entity(id) => match world.context_ref().entities.get(id) {
            Some(entity) => (
                entity.base.on_ground,
                entity.base.physics.support.block == Some(pos),
                entity.base.pos,
            ),
            None => return false,
        },
    };
    on_ground
        && (supported || (at.x >= area[0] && at.x <= area[3] && at.z >= area[2] && at.z <= area[5]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redstone::interact::testing::{p, s};
    use crate::redstone::plate::tests::item_at;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;

    fn pos_of(world: &MemoryWorld, id: i32) -> Vec3 {
        world.context_ref().entities.get(id).unwrap().base.pos
    }

    /// A stone block moving east from `(0, 64, 0)` into `(1, 64, 0)` (the moving piston at
    /// the destination), at progress 0.
    fn moving(
        world: &mut MemoryWorld,
        moved: u16,
        direction: Direction,
    ) -> (BlockPos, MovingPiston) {
        let pos = p(1, 64, 0);
        let piston = MovingPiston::new(moved, direction, true, false);
        world.put(pos, s("moving_piston"));
        super::super::moving::create(world, pos, piston);
        (pos, piston)
    }

    /// Adds the record decoded from a stored `name` compound at `pos`.
    fn stored_at(world: &mut MemoryWorld, name: &str, pos: Vec3, key: &str) -> i32 {
        use crate::entity::nbt::{Decoded, decode};
        let at = plank_nbt::Tag::List(vec![
            plank_nbt::Tag::Double(pos.x),
            plank_nbt::Tag::Double(pos.y),
            plank_nbt::Tag::Double(pos.z),
        ]);
        let mut stored = plank_nbt::Compound::new().with("id", name).with("Pos", at);
        if !key.is_empty() {
            stored.insert(key, plank_nbt::Tag::Byte(1));
        }
        let Decoded::Record(mut record) = decode(&stored) else {
            panic!("{name} decodes into a record");
        };
        record.base.id = world.context().entity_ids.next();
        crate::entity::add_fresh_entity(world, *record)
    }

    /// The x of the saved `Pos` of the entity `id`.
    fn saved_x(world: &MemoryWorld, id: i32) -> f64 {
        let entity = world.context_ref().entities.get(id).unwrap();
        let saved = crate::entity::nbt::encode(entity).unwrap();
        match saved.get("Pos") {
            Some(plank_nbt::Tag::List(list)) => match list.first() {
                Some(plank_nbt::Tag::Double(x)) => *x,
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }

    /// Only the entities whose push reaction is "ignore" stay: an armor stand (with or without
    /// gravity) and an end crystal are pushed and saved where they arrive.
    #[test]
    fn stands_and_crystals_are_pushed_and_the_ignoring_kinds_stay() {
        for (name, key, pushed) in [
            ("minecraft:armor_stand", "", true),
            ("minecraft:armor_stand", "NoGravity", true),
            ("minecraft:armor_stand", "Marker", false),
            ("minecraft:end_crystal", "", true),
            ("minecraft:area_effect_cloud", "", false),
            ("minecraft:ominous_item_spawner", "", false),
            ("minecraft:marker", "", false),
            ("minecraft:interaction", "", false),
            ("minecraft:item_display", "", false),
        ] {
            let mut world = MemoryWorld::new();
            for x in -2..=6 {
                world.put(p(x, 63, 0), s("stone"));
            }
            let (pos, piston) = moving(&mut world, s("stone"), Direction::East);
            let start = Vec3::new(1.55, 64.0, 0.5);
            let id = stored_at(&mut world, name, start, key);
            move_collided_entities(&mut world, pos, 0.5, &piston);
            let moved = pos_of(&world, id).x;
            assert_eq!(moved > start.x, pushed, "{name} {key}: {moved}");
            assert!((saved_x(&world, id) - moved).abs() < 1e-9, "{name} {key}");
        }
    }

    /// A frame or painting that hangs breaks; a fixed frame neither breaks nor moves.
    #[test]
    fn a_fixed_frame_stays_where_it_hangs() {
        let mut world = MemoryWorld::new();
        let (pos, piston) = moving(&mut world, s("stone"), Direction::East);
        let start = Vec3::new(1.5, 64.5, 0.5);
        let id = stored_at(&mut world, "minecraft:item_frame", start, "Fixed");
        let before = pos_of(&world, id);
        move_entry(
            &mut world,
            IndexEntry::Entity(id),
            MoverType::Piston,
            Vec3::new(0.5, 0.0, 0.0),
        );
        move_collided_entities(&mut world, pos, 0.5, &piston);
        assert_eq!(pos_of(&world, id), before);
    }

    /// D40: an extending piston pushes an item in the way by the delta plus 0.01 per half
    /// step (clamped to 0.51 a tick), keeps it active, and asks the application to move a
    /// player.
    #[test]
    fn piston_pushes_items_and_players() {
        let mut world = MemoryWorld::new();
        for x in -2..=6 {
            world.put(p(x, 63, 0), s("stone"));
        }
        let (pos, piston) = moving(&mut world, s("stone"), Direction::East);
        // The item's box (0.25 wide) starts 0.1 into the block the stone enters.
        let item = item_at(&mut world, Vec3::new(1.225, 64.0, 0.5));
        world.add_player(PlayerFacts::standing(50, Vec3::new(1.4, 64.0, 1.4)));
        move_collided_entities(&mut world, pos, 0.5, &piston);
        let moved = pos_of(&world, item);
        // The stone's leading face goes from x 1.0 to 1.5: the item (min x 1.1) by 0.4 + 0.01.
        assert!((moved.x - (1.225 + 0.41)).abs() < 1e-9, "{moved:?}");
        assert!(
            world
                .context_ref()
                .entities
                .activation
                .entity(item)
                .activated_tick
                > 0
        );
        // The player (box from x 1.1 to 1.7, z 1.1 to 1.7) is not in the stone's path.
        assert!(
            !world
                .context_ref()
                .events
                .entities
                .events()
                .iter()
                .any(|e| matches!(e, EntityEvent::PlayerMove { .. }))
        );
        world.add_player(PlayerFacts::standing(50, Vec3::new(1.4, 64.0, 0.5)));
        let piston = MovingPiston {
            progress: 0.5,
            ..piston
        };
        move_collided_entities(&mut world, pos, 1.0, &piston);
        let requests: Vec<&EntityEvent> = world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter(|e| matches!(e, EntityEvent::PlayerMove { .. }))
            .collect();
        assert_eq!(requests.len(), 1);
        let EntityEvent::PlayerMove {
            target,
            mover,
            delta,
        } = requests[0]
        else {
            unreachable!()
        };
        assert_eq!((*target, *mover), (50, MoverType::Piston));
        // Face from 1.5 to 2.0; the player's box starts at 1.1: 0.9 capped at 0.5, + 0.01.
        assert!((delta.x - 0.51).abs() < 1e-9 && delta.y == 0.0 && delta.z == 0.0);
        // The item was pushed again in the same game tick: the clamp keeps it at 0.51 total.
        let again = pos_of(&world, item);
        assert!((again.x - (1.225 + 0.51)).abs() < 1e-9, "{again:?}");
        // A flying player is ignored.
        let mut flying = PlayerFacts::standing(50, Vec3::new(1.4, 64.0, 0.5));
        flying.creative_flying = true;
        assert!(!ignores_push(&world, IndexEntry::Player(50)));
        world.add_player(flying);
        assert!(ignores_push(&world, IndexEntry::Player(50)));
    }

    /// A retracting base pulls an entity caught in its cell back out against the piston
    /// direction, by the capped distance plus the nudge, only when the entity pokes less
    /// than the nudge past the far face.
    #[test]
    fn fix_entity_within_piston_base_pulls_caught_entity_out() {
        // The item box (0.25 wide) at x 0.88 spans 0.755..1.005: past the base cell's
        // east face (1.0) by 0.005. The step cap 0.5 plus the nudge moves it west 0.51.
        let mut world = MemoryWorld::new();
        let item = item_at(&mut world, Vec3::new(0.88, 64.0, 0.5));
        fix_entity_within_piston_base(
            &mut world,
            p(0, 64, 0),
            IndexEntry::Entity(item),
            Direction::East,
            0.5,
        );
        let moved = pos_of(&world, item);
        assert!((moved.x - (0.88 - 0.51)).abs() < 1e-9, "{moved:?}");
        assert!((moved.y - 64.0).abs() < 1e-9, "{moved:?}");
        assert!((moved.z - 0.5).abs() < 1e-9, "{moved:?}");

        // Poking 0.05 past the far face fails the near-equal test: nothing moves.
        let mut world = MemoryWorld::new();
        let item = item_at(&mut world, Vec3::new(0.925, 64.0, 0.5));
        fix_entity_within_piston_base(
            &mut world,
            p(0, 64, 0),
            IndexEntry::Entity(item),
            Direction::East,
            0.5,
        );
        assert!((pos_of(&world, item).x - 0.925).abs() < 1e-9);
    }

    /// An entity clear of the base cell is not moved at all: the intersection
    /// test runs before any movement distance is considered.
    #[test]
    fn fix_entity_within_piston_base_leaves_clear_entities() {
        let mut world = MemoryWorld::new();
        let item = item_at(&mut world, Vec3::new(5.5, 64.0, 0.5));
        fix_entity_within_piston_base(
            &mut world,
            p(0, 64, 0),
            IndexEntry::Entity(item),
            Direction::East,
            0.5,
        );
        let moved = pos_of(&world, item);
        assert!((moved.x - 5.5).abs() < 1e-9, "{moved:?}");
        assert!((moved.y - 64.0).abs() < 1e-9, "{moved:?}");
        assert!((moved.z - 0.5).abs() < 1e-9, "{moved:?}");
    }

    /// A slime block moving near an entity keeps it active for 10 ticks, push or no push.
    #[test]
    fn a_slime_launch_keeps_the_entity_active() {
        let mut world = MemoryWorld::new();
        let (pos, piston) = moving(&mut world, s("slime_block"), Direction::East);
        // In the moving block's area, behind its leading face.
        let item = item_at(&mut world, Vec3::new(0.5, 64.0, 0.5));
        world.context().entities.activation.set_server_tick(40);
        move_collided_entities(&mut world, pos, 0.5, &piston);
        let kept = world.context_ref().entities.activation.entity(item);
        assert!(kept.immunity_tick >= 50, "{kept:?}");
        assert!(kept.activated_tick >= 50, "{kept:?}");
    }

    /// D40: a moving slime block sets the motion on its axis (not for players); a moving honey
    /// block drags the entities standing on it sideways; a stone block drags nothing.
    #[test]
    fn sticky_drag_slime_honey() {
        let mut world = MemoryWorld::new();
        let (pos, piston) = moving(&mut world, s("slime_block"), Direction::East);
        let item = item_at(&mut world, Vec3::new(1.225, 64.2, 0.5));
        world.context().entities.get_mut(item).unwrap().base.motion = Vec3::new(0.0, -0.3, 0.2);
        move_collided_entities(&mut world, pos, 0.5, &piston);
        let motion = world.context_ref().entities.get(item).unwrap().base.motion;
        assert_eq!((motion.x, motion.y, motion.z), (1.0, -0.3, 0.2));

        // Honey: the item rides on top (on the ground, its position over the block).
        let mut world = MemoryWorld::new();
        let (pos, piston) = moving(&mut world, s("honey_block"), Direction::East);
        // The block is at x 0..1 at progress 0 (one block behind its destination).
        let rider = item_at(&mut world, Vec3::new(0.5, 64.9375, 0.5));
        world
            .context()
            .entities
            .get_mut(rider)
            .unwrap()
            .base
            .on_ground = true;
        let airborne = item_at(&mut world, Vec3::new(0.6, 64.9375, 0.5));
        move_stuck_entities(&mut world, pos, 0.5, &piston);
        assert!((pos_of(&world, rider).x - 1.0).abs() < 1e-9);
        assert!((pos_of(&world, airborne).x - 0.6).abs() < 1e-9);

        let mut world = MemoryWorld::new();
        let (pos, piston) = moving(&mut world, s("stone"), Direction::East);
        let rider = item_at(&mut world, Vec3::new(0.5, 65.0, 0.5));
        world
            .context()
            .entities
            .get_mut(rider)
            .unwrap()
            .base
            .on_ground = true;
        move_stuck_entities(&mut world, pos, 0.5, &piston);
        assert!((pos_of(&world, rider).x - 0.5).abs() < 1e-9);
    }

    /// The no-clip direction is set only while an entity is moved.
    #[test]
    fn no_clip_only_during_moves() {
        assert_eq!(no_clip(), None);
        let mut world = MemoryWorld::new();
        let (pos, piston) = moving(&mut world, s("stone"), Direction::East);
        item_at(&mut world, Vec3::new(1.225, 64.0, 0.5));
        move_collided_entities(&mut world, pos, 0.5, &piston);
        assert_eq!(no_clip(), None);
    }

    /// The block-attached entity of `name` in the cell `(1, 64, 0)`.
    fn attached_at_the_cell(world: &mut MemoryWorld, name: &str, fixed: bool) -> i32 {
        use crate::entity::static_entity::{StaticKind, hanging, place};
        use plank_nbt::{Compound, Tag};

        let cell = p(1, 64, 0);
        match name {
            "minecraft:leash_knot" => {
                crate::entity::mob::leash::get_or_create_knot(world, cell).unwrap()
            }
            "minecraft:cushion" => {
                let raw = Compound::new()
                    .with("id", name)
                    .with(
                        "Pos",
                        Tag::List(vec![Tag::Double(1.5), Tag::Double(64.0), Tag::Double(0.5)]),
                    )
                    .with("block_pos", Tag::IntArray(vec![cell.x, cell.y, cell.z]))
                    .with("color", "red");
                place::spawn(world, raw).unwrap()
            }
            _ => {
                let painting = name == "minecraft:painting";
                let spec = hanging::Spec {
                    kind: if painting {
                        StaticKind::Painting
                    } else {
                        StaticKind::ItemFrame
                    },
                    block: cell,
                    // A painting faces south, a frame up.
                    direction: if painting { 3 } else { 1 },
                    width: i32::from(painting),
                    height: i32::from(painting),
                    has_map: false,
                    fixed,
                };
                let mut raw = hanging::new_raw(name, &spec, None);
                if fixed {
                    raw.insert("Fixed", true);
                }
                place::spawn(world, raw).unwrap()
            }
        }
    }

    /// `BlockAttachedEntity.move`: a piston that would move a cushion, frame, painting or
    /// leash knot breaks it instead, with its drop; a fixed frame stays as it is.
    #[test]
    fn a_piston_breaks_block_attached_entities() {
        for (name, drop, fixed) in [
            ("minecraft:cushion", Some("minecraft:red_cushion"), false),
            ("minecraft:item_frame", Some("minecraft:item_frame"), false),
            ("minecraft:painting", Some("minecraft:painting"), false),
            ("minecraft:leash_knot", None, false),
            ("minecraft:item_frame", None, true),
        ] {
            let mut world = MemoryWorld::new();
            world.context().rules.entity_drops = true;
            let id = attached_at_the_cell(&mut world, name, fixed);
            let start = pos_of(&world, id);
            let (pos, piston) = moving(&mut world, s("stone"), Direction::East);
            move_collided_entities(&mut world, pos, 0.5, &piston);
            let kept = world.context_ref().entities.get(id);
            if fixed {
                assert_eq!(kept.expect("a fixed frame stays").base.pos, start);
                continue;
            }
            assert!(kept.is_none(), "{name}");
            let dropped: Vec<&str> = world
                .context_ref()
                .entities
                .iter()
                .filter_map(|e| match &e.kind {
                    EntityKind::Item(item) => Some(item.stack().item().name()),
                    _ => None,
                })
                .collect();
            assert_eq!(dropped, drop.into_iter().collect::<Vec<_>>(), "{name}");
        }
    }
}
