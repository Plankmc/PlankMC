//! Cushions (`minecraft:cushion`): placing one from its item, sitting on it and breaking it.
//!
//! * Placing ([`use_item`]): only on the top of a block. The cushion needs a block outline
//!   just below it, must not be buried in blocks and may not overlap another cushion. It takes
//!   the item's color, name and entity data.
//! * Sitting ([`interact`]): one passenger, who does not sneak. The mount seam places it,
//!   lets it sneak off and plays the get-up sound.
//! * Breaking ([`hurt`], [`thunder_hit`], [`drop_item`]): any damage removes it and drops the
//!   item, under the rules of a block-attached entity; a player also needs the right to build
//!   there.
//! * Every 101 ticks ([`tick`]): lava and fire hurt it, and one that lost its support or is
//!   walled in by suffocating blocks drops.

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_items::components::ComponentType;
use plank_items::components::scalar::DyeColor;
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::{
    StaticEntity, StaticKind, armor_stand, containing, doubles, hanging, is_creative_player,
    item_named_like, place, play_sound, player_facts, post_event,
};
use crate::blocks::families::state as block_state;
use crate::entity::item::{self, DEFAULT_PICKUP_DELAY, RANDOM_MOTION, SpawnSpec};
use crate::entity::physics::collide::{floor, for_each_block_shape, moved, strict_intersects};
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::entity::players::PlayerPort;
use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason, mount, remove_entity};
use crate::interaction::clip::{aabb_clip, approximate_nearest};
use crate::interaction::place_context::{Hand, Hit, PlaceContext, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseOutcome, may_interact};
use crate::living::damage::DamageSource;
use crate::world::events::{Particle, SoundSource, WorldEvent};
use crate::world::game_event::GameEvent;
use crate::world::{BlockWorld, Direction};

/// The ticks between two checks (Spigot's `hanging-tick-frequency`); the first one is
/// offset by the entity id.
const CHECK_INTERVAL: i32 = 100;
/// The cushion's width.
const WIDTH: f64 = 1.0;
/// The cushion's height.
const HEIGHT: f64 = 0.25;
/// How far below its bottom a block outline still supports it.
const ANCHOR_REACH: f64 = 1.0 / 64.0;
/// How much further down the search for that outline goes.
const ANCHOR_SEARCH: f64 = 0.125;
/// The invulnerable ticks of the item a lightning strike drops.
const STRUCK_ITEM_INVULNERABLE: i32 = 20;

/// The cushion's dye color (`color`, white when missing or unknown).
pub fn color(stored: &StaticEntity) -> DyeColor {
    stored
        .raw
        .string("color")
        .and_then(|name| DyeColor::ALL.iter().find(|color| color.name() == name))
        .copied()
        .unwrap_or(DyeColor::White)
}

/// `CushionItem.useOn`: places the cushion of `stack` on `hit`; `None` for another item.
pub fn use_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    stack
        .item()
        .name()
        .ends_with("_cushion")
        .then(|| place_cushion(world, placer, hand, stack, hit))
}

fn place_cushion(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> UseOutcome {
    let fail = UseOutcome::of(InteractionResult::Fail);
    let hit = surface_hit(world.as_dyn(), placer, hit);
    if hit.face != Direction::Up {
        return fail;
    }
    let cell = PlaceContext::new(world.as_dyn(), placer, hand, stack, hit).clicked_pos();
    let pos = Vec3::new(
        f64::from(cell.x) + 0.5,
        hit.location.y,
        f64::from(cell.z) + 0.5,
    );
    let bounds = [
        pos.x - WIDTH / 2.0,
        pos.y,
        pos.z - WIDTH / 2.0,
        pos.x + WIDTH / 2.0,
        pos.y + HEIGHT,
        pos.z + WIDTH / 2.0,
    ];
    if !survives(world.as_dyn(), &bounds)
        || buried(world.as_dyn(), &bounds)
        || occupied(world.as_dyn(), &bounds)
    {
        return fail;
    }
    // `Direction.fromYRot(rotation).toYRot()`: the nearest quarter turn.
    #[allow(clippy::cast_precision_loss, reason = "a quarter turn index")]
    let yaw = ((placer.yaw / 90.0 + 0.5).floor().rem_euclid(4.0)) * 90.0;
    let Some(id) = place::spawn(world, new_raw(pos, yaw, stack)) else {
        return fail;
    };
    destroy_if_in_fire(world, id);
    let silent = world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.silent);
    // 26.4 keeps a silent cushion quiet here too.
    if !(silent && plank_data::game_data::current() == plank_data::GameVersion::V26_4) {
        play_sound(
            world,
            pos,
            "minecraft:entity.cushion.place",
            SoundSource::Blocks,
            0.75,
            0.8,
        );
    }
    post_event(
        world,
        GameEvent::ENTITY_PLACE,
        pos,
        Some(EntityRef::Player(placer.entity_id)),
    );
    stack.shrink(1);
    UseOutcome::of(InteractionResult::Success(SwingSource::Client))
}

/// The hit the placement uses: on a block of `#cushion_uses_collision_shape` the eye's ray
/// is cut against the block's collision shape instead of what the player aimed at.
fn surface_hit(world: &dyn BlockWorld, placer: &Placer, hit: Hit) -> Hit {
    let state = world.state(hit.pos);
    if !block_state::in_tag(state, "minecraft:cushion_uses_collision_shape") {
        return hit;
    }
    let from = placer.eyes;
    let ray = [
        hit.location.x - from.x,
        hit.location.y - from.y,
        hit.location.z - from.z,
    ];
    let length = (ray[0] * ray[0] + ray[1] * ray[1] + ray[2] * ray[2]).sqrt();
    if length < 1.0e-5 {
        return hit;
    }
    let past = 0.001 / length;
    let to = Vec3::new(
        hit.location.x + ray[0] * past,
        hit.location.y + ray[1] * past,
        hit.location.z + ray[2] * past,
    );
    let shape = collision_shape_for(world, state, hit.pos, &CollisionContext::empty());
    clip_boxes(&shape, hit.pos, from, to).unwrap_or(hit)
}

/// `VoxelShape.clip` of the block's `shape`: where the segment enters it. Only a hit on a
/// top face is told apart (`Up`); any other face refuses a cushion alike.
fn clip_boxes(shape: &[Aabb], pos: BlockPos, from: Vec3, to: Vec3) -> Option<Hit> {
    let offset = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
    let diff = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z);
    let test = Vec3::new(
        from.x + diff.x * 0.001,
        from.y + diff.y * 0.001,
        from.z + diff.z * 0.001,
    );
    let boxes = || shape.iter().map(|aabb| moved(aabb, offset));
    if boxes().any(|b| {
        (b[0]..b[3]).contains(&test.x)
            && (b[1]..b[4]).contains(&test.y)
            && (b[2]..b[5]).contains(&test.z)
    }) {
        return Some(Hit {
            pos,
            face: approximate_nearest(diff.x, diff.y, diff.z).opposite(),
            location: test,
            inside: true,
        });
    }
    let distance = |p: Vec3| {
        let (x, y, z) = (p.x - from.x, p.y - from.y, p.z - from.z);
        x * x + y * y + z * z
    };
    boxes()
        .filter_map(|b| aabb_clip(&b, from, to).map(|location| (b, location)))
        .min_by(|(_, a), (_, b)| distance(*a).total_cmp(&distance(*b)))
        .map(|(b, location)| Hit {
            pos,
            face: if diff.y < 0.0 && (location.y - b[4]).abs() < 1.0e-7 {
                Direction::Up
            } else {
                Direction::North
            },
            location,
            inside: false,
        })
}

/// The cells from the one holding `min` to the one holding `max`.
fn cells(aabb: &Aabb) -> impl Iterator<Item = BlockPos> {
    let (min, max) = (
        BlockPos::new(floor(aabb[0]), floor(aabb[1]), floor(aabb[2])),
        BlockPos::new(floor(aabb[3]), floor(aabb[4]), floor(aabb[5])),
    );
    (min.x..=max.x).flat_map(move |x| {
        (min.y..=max.y).flat_map(move |y| (min.z..=max.z).map(move |z| BlockPos::new(x, y, z)))
    })
}

/// `AABB.nextDeflated`: every face one double inwards.
fn next_deflated(aabb: &Aabb) -> Aabb {
    [
        aabb[0].next_up(),
        aabb[1].next_up(),
        aabb[2].next_up(),
        aabb[3].next_down(),
        aabb[4].next_down(),
        aabb[5].next_down(),
    ]
}

/// `wouldSurviveAt`: a block outline reaches the slice just below the box, and not every
/// block the box lies in suffocates.
fn survives(world: &dyn BlockWorld, bounds: &Aabb) -> bool {
    let anchor = [
        bounds[0],
        bounds[1] - ANCHOR_REACH,
        bounds[2],
        bounds[3].next_down(),
        bounds[1],
        bounds[5].next_down(),
    ];
    let mut search = anchor;
    search[1] -= ANCHOR_SEARCH;
    let anchored = cells(&search).any(|pos| {
        let shape = crate::blocks::support::outline_shape(world.state(pos));
        // `shape.bounds()`: the box around the whole outline.
        let Some(whole) = shape.iter().copied().reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].min(b[2]),
                a[3].max(b[3]),
                a[4].max(b[4]),
                a[5].max(b[5]),
            ]
        }) else {
            return false;
        };
        let offset = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
        strict_intersects(&moved(&whole, offset), &anchor)
    });
    anchored
        && !cells(&next_deflated(bounds))
            .all(|pos| plank_data::physics::state(world.state(pos)).is_some_and(|p| p.suffocating))
}

/// `isAnchorBuried`: block collision shapes cover the whole slice the cushion rests on.
fn buried(world: &dyn BlockWorld, bounds: &Aabb) -> bool {
    let mut slice = *bounds;
    slice[4] = bounds[1] + ANCHOR_REACH;
    let slice = next_deflated(&slice);
    let mut covers: Vec<Aabb> = Vec::new();
    for_each_block_shape(
        world,
        &CollisionContext::empty(),
        &slice,
        |pos, _, shape| {
            let offset = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
            covers.extend(
                shape
                    .iter()
                    .map(|aabb| moved(aabb, offset))
                    .filter(|b| strict_intersects(b, &slice)),
            );
        },
    );
    !covers.is_empty() && covered(&slice, &covers)
}

/// Whether the union of `covers` leaves no part of `area` open.
fn covered(area: &Aabb, covers: &[Aabb]) -> bool {
    let lines = |axis: usize| {
        let mut values = vec![area[axis], area[axis + 3]];
        values.extend(
            covers
                .iter()
                .flat_map(|b| [b[axis], b[axis + 3]])
                .filter(|v| *v > area[axis] && *v < area[axis + 3]),
        );
        values.sort_by(f64::total_cmp);
        // Lines this close are one (`Shapes.join`).
        values.dedup_by(|a, b| (*a - *b).abs() < 1.0e-7);
        values
            .windows(2)
            .map(|pair| f64::midpoint(pair[0], pair[1]))
            .collect::<Vec<_>>()
    };
    let (xs, ys, zs) = (lines(0), lines(1), lines(2));
    xs.iter().all(|&x| {
        ys.iter().all(|&y| {
            zs.iter().all(|&z| {
                covers.iter().any(|b| {
                    (b[0]..=b[3]).contains(&x)
                        && (b[1]..=b[4]).contains(&y)
                        && (b[2]..=b[5]).contains(&z)
                })
            })
        })
    })
}

/// Whether another cushion is in `bounds`.
fn occupied(world: &dyn BlockWorld, bounds: &Aabb) -> bool {
    !world
        .context_ref()
        .entities
        .entities_in(bounds, |entity| {
            entity.base.is_alive() && is_cushion(entity)
        })
        .is_empty()
}

fn is_cushion(entity: &Entity) -> bool {
    matches!(&entity.kind, EntityKind::Static(stored) if stored.kind() == Some(StaticKind::Cushion))
}

/// The live cushion `id`.
fn live(world: &dyn BlockWorld, id: i32) -> Option<&Entity> {
    world
        .context_ref()
        .entities
        .get(id)
        .filter(|entity| entity.base.is_alive() && is_cushion(entity))
}

/// The stored compound of the cushion the item `stack` places at `pos`: its color and name,
/// then its `entity_data`.
fn new_raw(pos: Vec3, yaw: f32, stack: &ItemStack) -> Compound {
    let block = containing(pos);
    let dye = stack
        .get(ComponentType::CUSHION_COLOR)
        .and_then(|value| value.encode(ComponentType::CUSHION_COLOR, &NbtOps).ok())
        .unwrap_or_else(|| Tag::String(DyeColor::White.name().into()));
    let mut raw = Compound::new()
        .with("id", "minecraft:cushion")
        .with("Pos", doubles(pos))
        .with("Motion", doubles(Vec3::default()))
        .with("Air", Tag::Short(300))
        .with("OnGround", false)
        .with("color", dye);
    if let Some(name) = armor_stand::custom_name_of(stack) {
        raw.insert("CustomName", name);
    }
    if let Some(data) = place::entity_data_of(stack, "minecraft:cushion") {
        for (key, value) in data.iter() {
            if !matches!(key, "id" | "UUID") {
                raw.insert(key, Tag::clone(value));
            }
        }
    }
    // The placement decides where the cushion is and which way it faces.
    raw.insert("Pos", doubles(pos));
    raw.insert(
        "Rotation",
        Tag::List(vec![Tag::Float(yaw), Tag::Float(0.0)]),
    );
    raw.insert("block_pos", Tag::IntArray(vec![block.x, block.y, block.z]));
    raw
}

/// `destroyIfInFire`: a fire block inside the box hurts the cushion.
fn destroy_if_in_fire(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = live(world.as_dyn(), id) else {
        return;
    };
    let inner = next_deflated(&entity.base.bounding_box());
    if cells(&inner).any(|pos| block_state::in_tag(world.state(pos), "minecraft:fire")) {
        hurt(world, id, &DamageSource::of("minecraft:in_fire"));
    }
}

/// The fluid part of the check: lava at its position hurts it, with the burn sound.
fn touch_lava(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = live(world.as_dyn(), id) else {
        return;
    };
    let (pos, silent) = (entity.base.pos, entity.base.silent);
    let block = containing(pos);
    let fluid = crate::fluids::state::fluid_state(world.state(block));
    let surface = f64::from(block.y) + f64::from(fluid.height(world.as_dyn(), block));
    if !fluid.is_lava() || pos.y >= surface {
        return;
    }
    if hurt(world, id, &DamageSource::of("minecraft:lava")) && !silent {
        let pitch = 2.0 + world.context().entity_random.next_float() * 0.4;
        play_sound(
            world,
            pos,
            "minecraft:entity.generic.burn",
            SoundSource::Neutral,
            0.4,
            pitch,
        );
    }
}

/// The tick of the cushion `id`: the check of every 101 ticks.
pub fn tick(world: &mut dyn BlockWorld, id: i32) {
    let due = live(world.as_dyn(), id).is_some_and(|entity| {
        let offset = entity.base.id.rem_euclid(CHECK_INTERVAL);
        (entity.base.tick_count + offset) % (CHECK_INTERVAL + 1) == 0
    });
    if !due {
        return;
    }
    touch_lava(world, id);
    destroy_if_in_fire(world, id);
    let Some(entity) = live(world.as_dyn(), id) else {
        return;
    };
    if survives(world.as_dyn(), &entity.base.bounding_box()) {
        return;
    }
    let snapshot = entity.clone();
    remove_entity(world, id, RemovalReason::Discarded);
    drop_item(world, &snapshot, None);
}

/// `hurtServer` of the cushion `id`, an attack included: whether the hurt counted. A player
/// behind it must be allowed to build and to interact with its block.
pub fn hurt(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) -> bool {
    let Some(block) = live(world.as_dyn(), id).and_then(|entity| match &entity.kind {
        EntityKind::Static(stored) => stored.block_pos(),
        _ => None,
    }) else {
        return false;
    };
    if let Some(EntityRef::Player(player)) = source.causing
        && let Some(facts) = player_facts(world.as_dyn(), player)
        && (!crate::interaction::rules::may_build(facts.game_mode)
            || !may_interact(
                facts.spawn_protection.as_ref(),
                &world.world_border(),
                block,
            ))
    {
        return false;
    }
    hanging::block_attached_hurt(world, id, source, |world, snapshot, caused_by| {
        drop_item(world, snapshot, caused_by);
    })
}

/// `Cushion.thunderHit`: the bolt removes the cushion, whatever protects it from damage,
/// and the dropped item outlasts the bolt.
pub fn thunder_hit(world: &mut dyn BlockWorld, id: i32, bolt: i32) {
    let Some(snapshot) = live(world.as_dyn(), id).cloned() else {
        return;
    };
    let by = Some(EntityRef::Stored(bolt));
    hanging::record_last_damage(world, id, &DamageSource::of("minecraft:lightning_bolt"));
    hanging::kill(world, id, by);
    if let Some(item) = drop_item(world, &snapshot, by)
        && let Some(item) = world.context().entities.get_mut(item)
    {
        item.base.invulnerable_time = STRUCK_ITEM_INVULNERABLE;
    }
}

/// `dropItem`: the break sound, the wool particles and, with `entity_drops` and unless a
/// creative player broke it, the cushion item; returns that item's entity id.
pub fn drop_item(
    world: &mut dyn BlockWorld,
    snapshot: &Entity,
    caused_by: Option<EntityRef>,
) -> Option<i32> {
    let EntityKind::Static(stored) = &snapshot.kind else {
        return None;
    };
    let dye = color(stored).name();
    let base = &snapshot.base;
    let pos = base.pos;
    if !base.silent {
        play_sound(
            world,
            pos,
            "minecraft:entity.cushion.break",
            SoundSource::Neutral,
            1.0,
            1.0,
        );
    }
    if let Some(wool) = plank_data::blocks::default_state(&format!("minecraft:{dye}_wool")) {
        let y = f64::from(base.height).mul_add(0.666_666_666_666_666_6, pos.y);
        world.context().events.push(WorldEvent::Particles {
            particle: Particle::Block(wool),
            override_limiter: false,
            always_show: false,
            pos: [pos.x, y, pos.z],
            dist: [base.width / 4.0, base.height / 4.0, base.width / 4.0],
            max_speed: [0.05; 3],
            count: 10,
        });
    }
    if !world.context_ref().rules.entity_drops || is_creative_player(world.as_dyn(), caused_by) {
        return None;
    }
    let stack = item_named_like(&format!("minecraft:{dye}_cushion"), &stored.raw)?;
    let spec = SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion: RANDOM_MOTION,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    item::spawn(world, stack, &spec)
}

/// `Cushion.interact`: the player `player` clicks the cushion `id` to sit on it.
pub fn interact(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    player: i32,
    sneaking: bool,
) -> InteractionResult {
    let Some(entity) = live(world.as_dyn(), id) else {
        return InteractionResult::Pass;
    };
    if sneaking || !entity.base.passenger_ids.is_empty() {
        return InteractionResult::Pass;
    }
    let (pos, silent) = (entity.base.pos, entity.base.silent);
    if !mount::mount_player(world, players, player, id) {
        return InteractionResult::Consume;
    }
    if !silent {
        play_sound(
            world,
            pos,
            "minecraft:entity.cushion.sit",
            SoundSource::Neutral,
            1.0,
            1.0,
        );
    }
    InteractionResult::Success(SwingSource::Server)
}

#[cfg(test)]
mod tests;
