//! Hanging entities (v1.0): item frames, glow item frames and paintings, with `HangingEntity`,
//! `BlockAttachedEntity`, `ItemFrame` and `Painting`'s rules.
//!
//! * Geometry ([`Spec`]): the box of a frame (0.0625 deep, 0.75 square, 1 square with a framed
//!   map, 0.46875 from the block's centre against its facing) or a painting (its variant's size,
//!   the box shifted to the left and up for even sizes), the pop box and the support box.
//! * Survival ([`survives`]): no block collision in the pop box (and, in 26.3 only, no world
//!   border collision: 26.4 checks the border at placement, [`can_be_placed`]), a solid block
//!   behind a frame (a diode too on a wall), solid blocks behind the whole box of a painting,
//!   and no other frame or painting in the pop box that faces the same way or, for a painting,
//!   is of its own type (`canCoexist`). Vanilla checks it when the item is used and every 101
//!   ticks of an entity's life ([`tick`]); it has no neighbour update.
//! * Breaking ([`hurt`], [`kill`], [`drop_item`]): a hit knocks a frame's item out first, a
//!   second one (or any hit on an empty frame, a painting, or a fixed frame hit by a creative
//!   player) removes it with its drops and sounds; creative players take nothing; the
//!   `entity_drops` rule gates the drops; explosions and mobs without `mob_griefing` follow
//!   `BlockAttachedEntity.hurtServer`.
//! * Frames ([`interact_frame`]): an item goes in, a filled frame turns it one step (8 steps),
//!   and the comparator next to the frame is told. Maps keep their item and nothing else (Plank
//!   has no map data).

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::{
    StaticEntity, StaticKind, air_block, is_creative_player, item_named_like, play_sound,
    post_event,
};
use crate::entity::events::EntityEvent;
use crate::entity::item::{self, DEFAULT_PICKUP_DELAY, RANDOM_MOTION, SpawnSpec};
use crate::entity::physics::collide::{no_block_collision, no_border_collision, no_collision};
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::game_event::GameEvent;

/// How far a hanging entity's centre sits from its block's centre, against its facing.
const SHIFT: f64 = 0.46875;
/// A hanging entity's thickness.
const DEPTH: f64 = 0.0625;
/// The ticks between the survival checks (`BlockAttachedEntity.CHECK_INTERVAL`).
const CHECK_INTERVAL: i32 = 100;
/// `1.0E-7`: the support box is deflated by it.
const DEFLATE: f64 = 1.0E-7;
/// A frame's side (`WIDTH`, `HEIGHT`).
const FRAME_SIZE: f64 = 0.75;

/// The unit step of the 3D direction value `d` (down, up, north, south, west, east).
pub const fn step(d: i32) -> (i32, i32, i32) {
    match d {
        0 => (0, -1, 0),
        1 => (0, 1, 0),
        2 => (0, 0, -1),
        3 => (0, 0, 1),
        4 => (-1, 0, 0),
        _ => (1, 0, 0),
    }
}

/// `Direction.getOpposite`.
pub const fn opposite(d: i32) -> i32 {
    d ^ 1
}

/// `Direction.getCounterClockWise` of a horizontal direction.
const fn counter_clockwise(d: i32) -> i32 {
    match d {
        2 => 4,
        4 => 3,
        3 => 5,
        _ => 2,
    }
}

/// Whether `d` is a horizontal direction.
pub const fn is_horizontal(d: i32) -> bool {
    d >= 2
}

/// `Direction.get2DDataValue` of a horizontal direction (south 0, west 1, north 2, east 3).
pub const fn data_2d(d: i32) -> i32 {
    match d {
        3 => 0,
        4 => 1,
        2 => 2,
        _ => 3,
    }
}

/// The yaw and pitch a hanging entity facing `d` has (`setDirection`).
#[allow(clippy::cast_precision_loss, reason = "0 to 270")]
pub fn rotation_of(kind: StaticKind, d: i32) -> (f32, f32) {
    if kind.is_item_frame() && !is_horizontal(d) {
        return (0.0, if d == 1 { -90.0 } else { 90.0 });
    }
    (data_2d(d) as f32 * 90.0, 0.0)
}

/// What decides where a hanging entity is and whether it can stay: the block it hangs on, its
/// facing and its size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spec {
    /// Frame or painting.
    pub kind: StaticKind,
    /// The block the entity occupies (`getPos`).
    pub block: BlockPos,
    /// The facing as a 3D direction value.
    pub direction: i32,
    /// A painting's width in blocks.
    pub width: i32,
    /// A painting's height in blocks.
    pub height: i32,
    /// A frame holds a map (its box is a full block).
    pub has_map: bool,
    /// A frame's `Fixed` flag.
    pub fixed: bool,
}

impl Spec {
    /// The spec of a stored frame or painting, `None` for another record.
    pub fn of(stored: &StaticEntity) -> Option<Self> {
        let kind = stored.kind()?;
        if !matches!(
            kind,
            StaticKind::ItemFrame | StaticKind::GlowItemFrame | StaticKind::Painting
        ) {
            return None;
        }
        let (width, height) = if kind == StaticKind::Painting {
            stored.painting_size()
        } else {
            (0, 0)
        };
        Some(Self {
            kind,
            block: stored.block_pos()?,
            direction: stored.facing()?,
            width,
            height,
            has_map: kind.is_item_frame()
                && stored
                    .frame_item()
                    .has(plank_items::components::ComponentType::MAP_ID),
            fixed: kind.is_item_frame() && stored.is_fixed(),
        })
    }

    /// `calculateBoundingBox`.
    pub fn bounding_box(&self) -> Aabb {
        let (sx, sy, sz) = step(self.direction);
        let centre = (
            f64::from(self.block.x) + 0.5 - f64::from(sx) * SHIFT,
            f64::from(self.block.y) + 0.5 - f64::from(sy) * SHIFT,
            f64::from(self.block.z) + 0.5 - f64::from(sz) * SHIFT,
        );
        if self.kind == StaticKind::Painting {
            return self.painting_box(centre);
        }
        let side = if self.has_map { 1.0 } else { FRAME_SIZE };
        self.frame_box(centre, side)
    }

    /// The box a frame is checked with: the map does not count (`getPopBox`).
    pub fn pop_box(&self) -> Aabb {
        if self.kind == StaticKind::Painting {
            return self.bounding_box();
        }
        let (sx, sy, sz) = step(self.direction);
        let centre = (
            f64::from(self.block.x) + 0.5 - f64::from(sx) * SHIFT,
            f64::from(self.block.y) + 0.5 - f64::from(sy) * SHIFT,
            f64::from(self.block.z) + 0.5 - f64::from(sz) * SHIFT,
        );
        self.frame_box(centre, FRAME_SIZE)
    }

    fn frame_box(&self, centre: (f64, f64, f64), side: f64) -> Aabb {
        let x = if matches!(self.direction, 4 | 5) {
            DEPTH
        } else {
            side
        };
        let y = if matches!(self.direction, 0 | 1) {
            DEPTH
        } else {
            side
        };
        let z = if matches!(self.direction, 2 | 3) {
            DEPTH
        } else {
            side
        };
        of_size(centre, x, y, z)
    }

    fn painting_box(&self, wall: (f64, f64, f64)) -> Aabb {
        let offset = |size: i32| if size % 2 == 0 { 0.5 } else { 0.0 };
        let (lx, _, lz) = step(counter_clockwise(self.direction));
        let across = offset(self.width);
        let centre = (
            wall.0 + f64::from(lx) * across,
            wall.1 + offset(self.height),
            wall.2 + f64::from(lz) * across,
        );
        let width = f64::from(self.width);
        let x = if matches!(self.direction, 4 | 5) {
            DEPTH
        } else {
            width
        };
        let z = if matches!(self.direction, 2 | 3) {
            DEPTH
        } else {
            width
        };
        of_size(centre, x, f64::from(self.height), z)
    }

    /// The centre of the box (`setPosRaw(center)`: a hanging entity's position).
    pub fn centre(&self) -> Vec3 {
        let b = self.bounding_box();
        Vec3::new(
            f64::midpoint(b[0], b[3]),
            f64::midpoint(b[1], b[4]),
            f64::midpoint(b[2], b[5]),
        )
    }

    /// `calculateSupportBox`: the box moved half a block against the facing and deflated.
    fn support_box(&self) -> Aabb {
        let b = self.bounding_box();
        let (sx, sy, sz) = step(self.direction);
        let (dx, dy, dz) = (
            f64::from(sx) * -0.5,
            f64::from(sy) * -0.5,
            f64::from(sz) * -0.5,
        );
        [
            b[0] + dx + DEFLATE,
            b[1] + dy + DEFLATE,
            b[2] + dz + DEFLATE,
            b[3] + dx - DEFLATE,
            b[4] + dy - DEFLATE,
            b[5] + dz - DEFLATE,
        ]
    }
}

/// `AABB.ofSize(centre, x, y, z)`.
fn of_size(c: (f64, f64, f64), x: f64, y: f64, z: f64) -> Aabb {
    [
        c.0 - x / 2.0,
        c.1 - y / 2.0,
        c.2 - z / 2.0,
        c.0 + x / 2.0,
        c.1 + y / 2.0,
        c.2 + z / 2.0,
    ]
}

/// `Mth.floor`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's cast"
)]
fn floor(v: f64) -> i32 {
    v.floor() as i32
}

/// `Level.noBlockCollision` and `noBorderCollision` of `popBox`, negated (26.3's
/// `HangingEntity.hasLevelCollision`).
fn has_level_collision(world: &dyn BlockWorld, pop_box: &Aabb) -> bool {
    !no_collision(world, pop_box, &CollisionContext::empty())
}

/// `HangingEntity.collidesWithBlocks` (26.4): the world border is no block collision.
fn collides_with_blocks(world: &dyn BlockWorld, pop_box: &Aabb) -> bool {
    !no_block_collision(world, pop_box, &CollisionContext::empty())
}

/// Whether the pop box collides with the world border (the placement check of 26.4's
/// `canBePlaced`; `Level.noBorderCollision`).
fn collides_with_border(world: &dyn BlockWorld, pop_box: &Aabb) -> bool {
    let position = Vec3::new(
        f64::midpoint(pop_box[0], pop_box[3]),
        pop_box[1],
        f64::midpoint(pop_box[2], pop_box[5]),
    );
    !no_border_collision(world, pop_box, position)
}

/// Whether the pop box collides with blocks: both kinds in 26.3, blocks only in 26.4.
fn pop_box_collides(world: &dyn BlockWorld, pop_box: &Aabb) -> bool {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        collides_with_blocks(world, pop_box)
    } else {
        has_level_collision(world, pop_box)
    }
}

/// A frame's support: `isSolid` or, on a wall, a repeater or comparator.
fn is_supporting(state: u16, horizontal: bool) -> bool {
    crate::blocks::families::state::is_solid(state)
        || (horizontal && crate::redstone::signal::is_diode(state))
}

/// `canCoexist`: no other hanging entity (a frame or painting but `exclude`) in the pop box
/// that is of the same facing or, unless `allow_same_type`, of the same type.
fn can_coexist(
    world: &dyn BlockWorld,
    spec: &Spec,
    type_id: i32,
    exclude: Option<i32>,
    allow_same_type: bool,
) -> bool {
    let facing = spec.direction;
    world
        .context_ref()
        .entities
        .entities_in(&spec.pop_box(), |other| {
            let EntityKind::Static(stored) = &other.kind else {
                return false;
            };
            if !other.base.is_alive()
                || Some(other.base.id) == exclude
                || !matches!(
                    stored.kind(),
                    Some(StaticKind::ItemFrame | StaticKind::GlowItemFrame | StaticKind::Painting)
                )
            {
                return false;
            }
            (!allow_same_type && other.base.type_id == type_id) || stored.facing() == Some(facing)
        })
        .is_empty()
}

/// `HangingEntity.survives` (and `ItemFrame.survives`): whether the entity described by `spec`
/// of type `type_id` can stay, `exclude` being its own record when it has one.
pub fn survives(world: &dyn BlockWorld, spec: &Spec, type_id: i32, exclude: Option<i32>) -> bool {
    if spec.kind.is_item_frame() {
        if spec.fixed {
            return true;
        }
        if pop_box_collides(world, &spec.pop_box()) {
            return false;
        }
        let (sx, sy, sz) = step(spec.direction);
        let behind = BlockPos::new(spec.block.x - sx, spec.block.y - sy, spec.block.z - sz);
        return is_supporting(world.state(behind), is_horizontal(spec.direction))
            && can_coexist(world, spec, type_id, exclude, true);
    }
    if pop_box_collides(world, &spec.pop_box()) {
        return false;
    }
    let support = spec.support_box();
    let (min, max) = (
        BlockPos::new(floor(support[0]), floor(support[1]), floor(support[2])),
        BlockPos::new(floor(support[3]), floor(support[4]), floor(support[5])),
    );
    for x in min.x..=max.x {
        for y in min.y..=max.y {
            for z in min.z..=max.z {
                if !is_supporting(world.state(BlockPos::new(x, y, z)), false) {
                    return false;
                }
            }
        }
    }
    can_coexist(world, spec, type_id, exclude, false)
}

/// `HangingEntity.canBePlaced` (26.4): the world border check of a placement, then survival.
/// In 26.3 [`survives`] itself checks the border (the caller there uses it directly).
pub fn can_be_placed(
    world: &dyn BlockWorld,
    spec: &Spec,
    type_id: i32,
    exclude: Option<i32>,
) -> bool {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4
        && collides_with_border(world, &spec.pop_box())
    {
        return false;
    }
    survives(world, spec, type_id, exclude)
}

/// Whether the record `id` still survives.
fn record_survives(world: &dyn BlockWorld, id: i32) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return true;
    };
    let EntityKind::Static(stored) = &entity.kind else {
        return true;
    };
    Spec::of(stored).is_none_or(|spec| survives(world, &spec, entity.base.type_id, Some(id)))
}

/// Whether `entity` is a frame or painting record.
pub fn is_hanging(entity: &Entity) -> bool {
    matches!(&entity.kind, EntityKind::Static(stored) if Spec::of(stored).is_some())
}

/// The tick of a hanging entity (`BlockAttachedEntity.tick`): every 101 ticks of its life,
/// the first one offset by its id (Paper), the entity checks that it survives, else it is
/// discarded with its drops.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let offset = entity.base.id.rem_euclid(CHECK_INTERVAL);
    if !entity.base.is_alive() || (entity.base.tick_count + offset) % (CHECK_INTERVAL + 1) != 0 {
        return;
    }
    if record_survives(world, id) {
        return;
    }
    let Some(snapshot) = world.context_ref().entities.get(id).cloned() else {
        return;
    };
    remove_entity(world, id, RemovalReason::Discarded);
    drop_item(world, &snapshot, None);
}

/// `BlockAttachedEntity.kill`: the entity is removed (a frame's map aside) and tells the game
/// it died, attributed to `by` or itself.
pub fn kill(world: &mut dyn BlockWorld, id: i32, by: Option<EntityRef>) {
    // `ItemFrame.onKilled`: the map's marker goes first.
    let framed = world.context_ref().entities.get(id).and_then(|entity| {
        let EntityKind::Static(stored) = &entity.kind else {
            return None;
        };
        stored
            .kind()
            .is_some_and(StaticKind::is_item_frame)
            .then(|| Some((stored.block_pos()?, stored.frame_item())))?
    });
    if let Some((pos, item)) = framed {
        remove_framed_map(world, id, pos, &item);
    }
    super::kill_entity(world, id, by);
}

/// `lastDamageSource` of a block-attached entity (and of an armor stand), kept by entity id
/// after the record leaves the store, pruned past 600 ticks on insert. Paper's backport
/// applies the rule to 26.3 as well as to 26.4.
pub fn record_last_damage(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    let now = world.game_time();
    let map = &mut world.context().removed_last_damage;
    map.retain(|_, (_, at)| now - *at <= 600);
    map.insert(id, (source.clone(), now));
}

/// `spawnAtLocation(stack)` of a hanging entity: an item entity at its centre, moved 0.15
/// along its facing, with the default pickup delay.
fn spawn_at_location(world: &mut dyn BlockWorld, snapshot: &Entity, stack: ItemStack) {
    let facing = match &snapshot.kind {
        EntityKind::Static(stored) => stored.facing().unwrap_or(3),
        _ => 3,
    };
    let (sx, sy, sz) = step(facing);
    // 26.4 lowers what a down-facing frame drops by 0.25 (`yItemOffset`); 26.3 has none.
    let y_offset = if sy < 0 && plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        -0.25
    } else {
        0.0
    };
    let spec = SpawnSpec {
        pos: [
            snapshot.base.pos.x + f64::from(sx) * f64::from(0.15_f32),
            snapshot.base.pos.y + y_offset,
            snapshot.base.pos.z + f64::from(sz) * f64::from(0.15_f32),
        ],
        motion: RANDOM_MOTION,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    item::spawn(world, stack, &spec);
}

/// The sound names of a frame type (`item_frame` or `glow_item_frame`).
fn frame_sound(kind: StaticKind, action: &str) -> String {
    let family = if kind == StaticKind::GlowItemFrame {
        "glow_item_frame"
    } else {
        "item_frame"
    };
    format!("minecraft:entity.{family}.{action}")
}

/// `dropItem(level, causedBy)` of the hanging entity `snapshot` (a record taken from the store
/// when it was removed, or the live one): a frame plays its break sound and drops itself with
/// its item, a painting plays its break sound and drops itself. Both tell the game a block
/// changed (a frame) and obey `entity_drops` and creative players.
pub fn drop_item(world: &mut dyn BlockWorld, snapshot: &Entity, caused_by: Option<EntityRef>) {
    let EntityKind::Static(stored) = &snapshot.kind else {
        return;
    };
    let Some(kind) = stored.kind() else {
        return;
    };
    let pos = snapshot.base.pos;
    if kind == StaticKind::Painting {
        if !world.context_ref().rules.entity_drops {
            return;
        }
        play_sound(
            world,
            pos,
            "minecraft:entity.painting.break",
            SoundSource::Neutral,
            1.0,
            1.0,
        );
        if !is_creative_player(world.as_dyn(), caused_by)
            && let Some(painting) = item_named_like("minecraft:painting", &stored.raw)
        {
            spawn_at_location(world, snapshot, painting);
        }
        return;
    }
    play_sound(
        world,
        pos,
        &frame_sound(kind, "break"),
        SoundSource::Neutral,
        1.0,
        1.0,
    );
    drop_frame_item(world, snapshot, caused_by, true);
    post_event(world, GameEvent::BLOCK_CHANGE, pos, caused_by);
}

/// `ItemFrame.removeFramedMap`: tells the application when `item` is a map.
fn remove_framed_map(world: &mut dyn BlockWorld, entity: i32, pos: BlockPos, item: &ItemStack) {
    if let Some(ComponentValue::Int(map)) = item.get(ComponentType::MAP_ID) {
        let map = *map;
        world
            .context()
            .events
            .entities
            .push(EntityEvent::FramedMapRemoved { map, pos, entity });
    }
}

/// `ItemFrame.dropItem(level, causedBy, withFrame)`: the item leaves the frame (the comparator
/// next to it is told) and, with `entity_drops` and unless a creative player caused it, drops
/// beside the frame item when `with_frame`; the drop chance of the frame decides the item.
fn drop_frame_item(
    world: &mut dyn BlockWorld,
    snapshot: &Entity,
    caused_by: Option<EntityRef>,
    with_frame: bool,
) {
    let EntityKind::Static(stored) = &snapshot.kind else {
        return;
    };
    let Some(spec) = Spec::of(stored) else {
        return;
    };
    if spec.fixed {
        return;
    }
    let item = stored.frame_item();
    let entity_drops = world.context_ref().rules.entity_drops;
    // Without `entity_drops` only a removal nobody caused takes the marker along.
    if entity_drops || caused_by.is_none() {
        remove_framed_map(world, snapshot.base.id, spec.block, &item);
    }
    // `setItem(EMPTY)`: a live frame loses its item, and the comparator is told either way.
    if let Some(live) = world.context().entities.get_mut(snapshot.base.id)
        && let EntityKind::Static(live) = &mut live.kind
    {
        live.set_frame_item(&ItemStack::default());
    }
    crate::redstone::signal::update_neighbour_for_output_signal(world, spec.block, air_block());
    if !entity_drops || is_creative_player(world.as_dyn(), caused_by) {
        return;
    }
    if with_frame {
        let name = if spec.kind == StaticKind::GlowItemFrame {
            "minecraft:glow_item_frame"
        } else {
            "minecraft:item_frame"
        };
        if let Some(frame) = item_named_like(name, &stored.raw) {
            spawn_at_location(world, snapshot, frame);
        }
    }
    if !item.is_empty() {
        let roll = world.context().entity_random.next_float();
        if roll < stored.item_drop_chance() {
            spawn_at_location(world, snapshot, item);
        }
    }
}

/// `isInvulnerableToBase` for a hanging entity.
fn invulnerable_to_base(world: &dyn BlockWorld, entity: &Entity, source: &DamageSource) -> bool {
    !entity.base.is_alive()
        || (entity.base.invulnerable
            && !source.is_tagged("minecraft:bypasses_invulnerability")
            && !is_creative_player(world, source.causing))
}

/// `BlockAttachedEntity.hurtServer`: refused when invulnerable (or when a mob caused it and
/// `mob_griefing` is off), else the entity is killed and drops through `drop`.
pub(super) fn block_attached_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    drop: fn(&mut dyn BlockWorld, &Entity, Option<EntityRef>),
) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    if invulnerable_to_base(world.as_dyn(), entity, source) {
        return false;
    }
    let by_mob = matches!(
        source.causing,
        Some(EntityRef::Stored(other))
            if matches!(
                world.context_ref().entities.get(other).map(|e| &e.kind),
                Some(EntityKind::Mob(_))
            )
    );
    if !world.context_ref().rules.mob_griefing && by_mob {
        return false;
    }
    if entity.base.is_alive() {
        let snapshot = entity.clone();
        record_last_damage(world, id, source);
        kill(world, id, source.causing);
        // `markHurt`: nothing to send for an entity that is gone.
        drop(world, &snapshot, source.causing);
    }
    true
}

/// `hurtServer` of a frame or painting (`ItemFrame` and `BlockAttachedEntity`): `false` for a
/// record that is no hanging entity, or when the hit changes nothing.
pub fn hurt(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) -> bool {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return false;
    };
    let EntityKind::Static(stored) = &entity.kind else {
        return false;
    };
    let Some(spec) = Spec::of(stored) else {
        return false;
    };
    if !spec.kind.is_item_frame() {
        return block_attached_hurt(world, id, source, drop_item);
    }
    let creative = is_creative_player(world.as_dyn(), source.causing);
    if spec.fixed {
        // `canHurtWhenFixed`: only what bypasses invulnerability, or a creative player.
        return (source.is_tagged("minecraft:bypasses_invulnerability") || creative)
            && block_attached_hurt(world, id, source, drop_item);
    }
    if invulnerable_to_base(world.as_dyn(), entity, source) {
        return false;
    }
    let has_item = !stored.frame_item().is_empty();
    if !source.is_tagged("minecraft:is_explosion") && has_item {
        let Some(snapshot) = world.context_ref().entities.get(id).cloned() else {
            return false;
        };
        drop_frame_item(world, &snapshot, source.causing, false);
        post_event(
            world,
            GameEvent::BLOCK_CHANGE,
            snapshot.base.pos,
            source.causing,
        );
        play_sound(
            world,
            snapshot.base.pos,
            &frame_sound(spec.kind, "remove_item"),
            SoundSource::Neutral,
            1.0,
            1.0,
        );
        return true;
    }
    block_attached_hurt(world, id, source, drop_item)
}

/// What a player's use of a frame did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameUse {
    /// Nothing (a fixed frame, an empty frame and an empty hand): the interaction passes.
    Pass,
    /// The item went in: the hand loses one item.
    Filled,
    /// A filled frame turned its item.
    Rotated,
}

/// `ItemFrame.interact`: a fixed frame passes; an empty frame takes one of the held item (a
/// removed frame passes); a filled frame plays its rotate sound and turns the item one step.
/// Both tell the game a block changed and the comparator beside it.
pub fn interact_frame(
    world: &mut dyn BlockWorld,
    id: i32,
    player: i32,
    held: &ItemStack,
) -> FrameUse {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return FrameUse::Pass;
    };
    let EntityKind::Static(stored) = &entity.kind else {
        return FrameUse::Pass;
    };
    let Some(spec) = Spec::of(stored) else {
        return FrameUse::Pass;
    };
    if !spec.kind.is_item_frame() || spec.fixed {
        return FrameUse::Pass;
    }
    let pos = entity.base.pos;
    let silent = entity.base.silent;
    let has_item = !stored.frame_item().is_empty();
    let rotation = stored.item_rotation();
    let who = Some(EntityRef::Player(player));
    if !has_item {
        if held.is_empty() || !entity.base.is_alive() {
            return FrameUse::Pass;
        }
        set_item(world, id, held);
        if !silent {
            play_sound(
                world,
                pos,
                &frame_sound(spec.kind, "add_item"),
                SoundSource::Neutral,
                1.0,
                1.0,
            );
        }
        post_event(world, GameEvent::BLOCK_CHANGE, pos, who);
        return FrameUse::Filled;
    }
    if !silent {
        play_sound(
            world,
            pos,
            &frame_sound(spec.kind, "rotate_item"),
            SoundSource::Neutral,
            1.0,
            1.0,
        );
    }
    set_rotation(world, id, rotation + 1);
    post_event(world, GameEvent::BLOCK_CHANGE, pos, who);
    FrameUse::Rotated
}

/// `ItemFrame.setItem(stack, true)`: one of `item` goes in and the comparator beside the frame
/// is told.
pub fn set_item(world: &mut dyn BlockWorld, id: i32, item: &ItemStack) {
    let Some(block) = write(world, id, |stored| stored.set_frame_item(item)) else {
        return;
    };
    crate::redstone::signal::update_neighbour_for_output_signal(world, block, air_block());
}

/// `ItemFrame.setRotation(rotation, true)`.
pub fn set_rotation(world: &mut dyn BlockWorld, id: i32, rotation: i32) {
    let Some(block) = write(world, id, |stored| stored.set_item_rotation(rotation)) else {
        return;
    };
    crate::redstone::signal::update_neighbour_for_output_signal(world, block, air_block());
}

/// Runs `change` on the stored record `id` and returns its block.
fn write(
    world: &mut dyn BlockWorld,
    id: i32,
    change: impl FnOnce(&mut StaticEntity),
) -> Option<BlockPos> {
    let entity = world.context().entities.get_mut(id)?;
    let EntityKind::Static(stored) = &mut entity.kind else {
        return None;
    };
    change(stored);
    stored.block_pos()
}

/// `ItemFrame.getAnalogOutput`: 0 when empty, else the rotation plus one.
pub fn analog_output(stored: &StaticEntity) -> i32 {
    if stored.frame_item().is_empty() {
        0
    } else {
        stored.item_rotation() + 1
    }
}

/// The comparator input of `ComparatorBlock.getItemFrame`: the one item frame (a glow one
/// too) in the block `at` facing `direction` (a 3D direction value), `None` for none or more
/// than one.
pub fn frame_signal(world: &dyn BlockWorld, at: BlockPos, direction: i32) -> Option<i32> {
    let aabb = [
        f64::from(at.x),
        f64::from(at.y),
        f64::from(at.z),
        f64::from(at.x + 1),
        f64::from(at.y + 1),
        f64::from(at.z + 1),
    ];
    let found = world
        .context_ref()
        .entities
        .entities_in(&aabb, |entity| match &entity.kind {
            EntityKind::Static(stored) => {
                entity.base.is_alive()
                    && stored.kind().is_some_and(StaticKind::is_item_frame)
                    && stored.facing() == Some(direction)
            }
            _ => false,
        });
    let [only] = found.as_slice() else {
        return None;
    };
    match &world.context_ref().entities.get(*only)?.kind {
        EntityKind::Static(stored) => Some(analog_output(stored)),
        _ => None,
    }
}

/// The raw compound of a new frame or painting of type `name` hanging as `spec` says, with the
/// stored keys vanilla writes.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a direction value is 0 to 5"
)]
pub fn new_raw(name: &str, spec: &Spec, variant: Option<&str>) -> Compound {
    let centre = spec.centre();
    let (yaw, pitch) = rotation_of(spec.kind, spec.direction);
    let mut raw = Compound::new()
        .with("id", name)
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(centre.x),
                Tag::Double(centre.y),
                Tag::Double(centre.z),
            ]),
        )
        .with(
            "Motion",
            Tag::List(vec![Tag::Double(0.0), Tag::Double(0.0), Tag::Double(0.0)]),
        )
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(yaw), Tag::Float(pitch)]),
        )
        .with("Air", Tag::Short(300))
        .with("OnGround", false)
        .with(
            "block_pos",
            Tag::IntArray(vec![spec.block.x, spec.block.y, spec.block.z]),
        );
    if spec.kind.is_item_frame() {
        raw.insert("ItemRotation", Tag::Byte(0));
        raw.insert("ItemDropChance", 1.0_f32);
        raw.insert("Facing", Tag::Byte(spec.direction as i8));
        raw.insert("Invisible", false);
        raw.insert("Fixed", false);
    } else {
        raw.insert("facing", Tag::Byte(data_2d(spec.direction) as i8));
        if let Some(variant) = variant {
            raw.insert("variant", variant);
        }
    }
    raw
}
