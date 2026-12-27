//! `EnderEyeItem` (`ender_eye`): the eye thrown at a located stronghold and the eye
//! inserted into an end portal frame.
//!
//! `use` (the air use): aiming at an end portal frame passes, so the frame's own use
//! runs. Otherwise the nearest stronghold within 100 chunks is located: none answers
//! `CONSUME` and the eye stays in the hand. With one, an `eye_of_ender` spawns at
//! `(x, y + height / 2, z)` of the thrower holding a copy of the stack, signalled to the
//! feature's lower corner; the `projectile_shoot` game event fires at the eye, the eye
//! is added, `used_ender_eye` triggers with the squared horizontal distance to the
//! feature, the launch sound plays at the thrower (`0.33 + r × 0.17` pitch from the
//! level random), one eye is consumed unless the thrower has infinite materials, and
//! the used statistic is awarded. The result is a server swing (`SUCCESS_SERVER`).

use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use super::clip::{self, ClipFluid};
use super::place_context::{Hand, Hit, Placer};
use super::shoot::{Archer, fresh_projectile, kind_mut, sound_at};
use super::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome, UseReply, can_build};
use crate::entity::EntityRef;
use crate::entity::projectile::ProjectileKind;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};

/// The ender eye item's name.
pub const ITEM: &str = "minecraft:ender_eye";
/// The launch sound (`SoundEvents.ENDER_EYE_LAUNCH`, at the thrower, `NEUTRAL`).
pub const LAUNCH_SOUND: &str = "minecraft:entity.ender_eye.launch";

/// Whether the user's ray ends on an end portal frame, where `EnderEyeItem.use` passes
/// (`useOn` takes the click). Every other use starts using the eye, whatever is found.
pub fn aims_at_frame(world: &dyn BlockWorld, placer: &Placer, range: f64) -> bool {
    let (from, to) = clip::hand_ray(placer, range);
    clip::clip(world, from, to, ClipFluid::None).is_some_and(|hit| {
        crate::blocks::families::state::name(world.state(hit.pos)) == "minecraft:end_portal_frame"
    })
}

/// `EnderEyeItem.use` (see the module documentation); `None` for another item, or aimed
/// at an end portal frame (`PASS`).
pub(crate) fn use_in_air(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    range: f64,
    half_height: f64,
) -> Option<UseOutcome> {
    if stack.item().name() != ITEM || stack.is_empty() {
        return None;
    }
    if aims_at_frame(world.as_dyn(), context.placer, range) {
        return None;
    }
    let player_pos = block_pos_of(archer.feet);
    let Some(feature) = world.find_nearest_eye_structure(player_pos) else {
        return Some(UseOutcome::of(InteractionResult::Consume));
    };
    let spawn = Vec3::new(archer.feet.x, archer.feet.y + half_height, archer.feet.z);
    let mut entity = fresh_projectile(world, "minecraft:eye_of_ender", spawn, archer.uuid)?;
    let carried = stack.copy_with_count(1);
    let ProjectileKind::EyeOfEnder(state) = kind_mut(&mut entity)? else {
        return None;
    };
    state.stack = carried;
    state.signal_to(
        spawn,
        Vec3::new(
            f64::from(feature.x),
            f64::from(feature.y),
            f64::from(feature.z),
        ),
        &mut world.context().entity_random,
    );
    // The eye is no projectile in vanilla: no owner (the spawn packet's data stays 0)
    // and no second `projectile_shoot` from a projectile tick.
    if let crate::entity::EntityKind::Projectile(projectile) = &mut entity.kind {
        projectile.common.owner = None;
        projectile.common.has_been_shot = true;
    }
    world.post_game_event(
        GameEvent::PROJECTILE_SHOOT,
        spawn,
        &GameEventContext::of(EntityRef::Player(archer.entity_id)),
    );
    crate::entity::add_fresh_entity(world, entity);
    let dx = archer.feet.x - f64::from(feature.x);
    let dz = archer.feet.z - f64::from(feature.z);
    world.context().award.trigger_facts(
        archer.entity_id,
        crate::award::trigger::USED_ENDER_EYE,
        crate::award::TriggerFacts {
            distance: Some(dx * dx + dz * dz),
            ..crate::award::TriggerFacts::default()
        },
    );
    let pitch = 0.33_f32 + context.random.next_float() * (0.5_f32 - 0.33_f32);
    sound_at(
        world,
        LAUNCH_SOUND,
        SoundSource::Neutral,
        archer.feet,
        1.0,
        pitch,
    );
    if !archer.infinite {
        stack.shrink(1);
    }
    world
        .context()
        .award
        .award(archer.entity_id, crate::stat::StatKind::Used, ITEM, 1);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Server,
    )))
}

/// Level event 1503 (`END_PORTAL_FRAME_FILL`): an eye was inserted into a frame.
pub const FILL_EVENT: i32 = 1503;
/// The global level event 1038 (`SOUND_END_PORTAL_SPAWN`) when the ring completes.
pub const SPAWN_EVENT: i32 = 1038;

/// `EnderEyeItem.useOn`: on an end portal frame without an eye, insert one (the frame's
/// state changes with flag 2, entities are pushed up by the taller collision shape, the
/// output signal updates, one eye is used and level event 1503 fires); when the ring
/// then matches the portal shape, its interior blocks are destroyed (with drops) and
/// replaced by end portal blocks and the global spawn event fires at the centre. A
/// cancelled `entity.change_block` (Paper) passes. `None` for another item, a frame
/// that already holds an eye, or a cancel (`PASS`).
pub(crate) fn use_on(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
) -> Option<UseOutcome> {
    if stack.item().name() != ITEM || stack.is_empty() {
        return None;
    }
    let pos = hit.pos;
    let state = world.state(pos);
    if crate::blocks::families::state::name(state) != "minecraft:end_portal_frame"
        || crate::blocks::families::state::get_bool(state, "eye")
    {
        return None;
    }
    let changed = crate::blocks::families::state::with_bool(state, "eye", true);
    let event = crate::hooks::EntityChangeBlock {
        entity: placer.entity_id,
        pos,
        to: changed,
        cancelled: false,
    };
    let context = world.context_ref();
    let scope = context.hook_scope();
    match context
        .hooks
        .ask(|hooks| hooks.entity_change_block(scope, &event))
    {
        crate::hooks::Decision::Allow | crate::hooks::Decision::Modify(true) => {}
        crate::hooks::Decision::Cancel | crate::hooks::Decision::Modify(false) => return None,
    }
    let new_state = crate::entity::push_up::push_entities_up(world, state, changed, pos);
    world.set_block_default(pos, new_state, crate::world::flags::UpdateFlags::CLIENTS);
    crate::redstone::signal::update_neighbour_for_output_signal(
        world,
        pos,
        crate::world::block_id(state),
    );
    // Paper takes the whole use back when the player may not build on one of the portal
    // cells it opens.
    if find_portal_shape(world, pos)
        .is_some_and(|front| portal_refused(world.as_dyn(), placer.entity_id, front))
    {
        world.set_block_default(pos, state, crate::interaction::place::REVERT_PLACE_FLAGS);
        return Some(UseOutcome {
            result: InteractionResult::Fail,
            replies: vec![UseReply::ResyncHeldSlot { hand, all: false }],
        });
    }
    stack.shrink(1);
    world
        .context()
        .events
        .push(crate::world::events::WorldEvent::LevelEvent {
            event: FILL_EVENT,
            pos,
            data: 0,
            global: false,
            except: None,
        });
    if let Some(front) = find_portal_shape(world, pos) {
        let base = portal_base(front);
        let portal = plank_data::blocks::default_state("minecraft:end_portal").unwrap_or(0);
        for dx in 0..3 {
            for dz in 0..3 {
                let cell = BlockPos::new(base.x + dx, base.y, base.z + dz);
                crate::world::destroy_block(
                    world,
                    cell,
                    true,
                    None,
                    crate::world::flags::UPDATE_LIMIT,
                );
                world.set_block_default(cell, portal, crate::world::flags::UpdateFlags::CLIENTS);
            }
        }
        world
            .context()
            .events
            .push(crate::world::events::WorldEvent::LevelEvent {
                event: SPAWN_EVENT,
                pos: BlockPos::new(base.x + 1, base.y, base.z + 1),
                data: 0,
                global: true,
                except: None,
            });
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// The first of the 3 × 3 portal cells of the ring found at `front`.
fn portal_base(front: BlockPos) -> BlockPos {
    BlockPos::new(front.x - 3, front.y, front.z - 3)
}

/// Whether the player `player` may not build on one of the portal cells of the ring found at
/// `front`.
fn portal_refused(world: &dyn BlockWorld, player: i32, front: BlockPos) -> bool {
    let base = portal_base(front);
    (0..3).any(|dx| {
        (0..3).any(|dz| {
            let cell = BlockPos::new(base.x + dx, base.y, base.z + dz);
            !can_build(world, player, cell)
        })
    })
}

/// The portal shape's pattern rows (`EndPortalFrameBlock.getOrCreatePortalShape`): `?`
/// anywhere, `v`/`^`/`>`/`<` a frame with an eye facing north/south/west/east. Indexed
/// `[forwards][right]`.
const PORTAL_PATTERN: [[u8; 5]; 5] = [*b"?vvv?", *b">???<", *b">???<", *b">???<", *b"?^^^?"];

/// The facing a pattern cell requires, `None` for the anywhere cell.
fn required_facing(cell: u8) -> Option<crate::world::Direction> {
    use crate::world::Direction;
    Some(match cell {
        b'v' => Direction::North,
        b'^' => Direction::South,
        b'>' => Direction::West,
        b'<' => Direction::East,
        _ => return None,
    })
}

/// `BlockPattern.find(level, origin)` for the portal shape: every pattern origin in the
/// cube `origin..origin+4` (x fastest, then y, then z), every `forwards`/`up` pair in
/// `Direction` order (`right = forwards × up`), the first match's origin (its
/// front-top-left).
fn find_portal_shape(world: &dyn BlockWorld, origin: BlockPos) -> Option<BlockPos> {
    use crate::world::Direction;
    const DIRECTIONS: [(Direction, (i32, i32, i32)); 6] = [
        (Direction::Down, (0, -1, 0)),
        (Direction::Up, (0, 1, 0)),
        (Direction::North, (0, 0, -1)),
        (Direction::South, (0, 0, 1)),
        (Direction::West, (-1, 0, 0)),
        (Direction::East, (1, 0, 0)),
    ];
    for oz in 0..5 {
        for oy in 0..5 {
            for ox in 0..5 {
                let start = BlockPos::new(origin.x + ox, origin.y + oy, origin.z + oz);
                for (_, forwards) in DIRECTIONS {
                    for (_, up) in DIRECTIONS {
                        // Parallel pairs are not a frame (vanilla's validity check).
                        let dot = forwards.0 * up.0 + forwards.1 * up.1 + forwards.2 * up.2;
                        if dot != 0 {
                            continue;
                        }
                        let right = (
                            forwards.1 * up.2 - forwards.2 * up.1,
                            forwards.2 * up.0 - forwards.0 * up.2,
                            forwards.0 * up.1 - forwards.1 * up.0,
                        );
                        if portal_matches(world, start, right, forwards) {
                            return Some(start);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Whether the portal pattern placed at `start` with the given `right` and `forwards`
/// axes matches: every required cell is a frame with an eye facing as required.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "pattern indices are 0..5"
)]
fn portal_matches(
    world: &dyn BlockWorld,
    start: BlockPos,
    right: (i32, i32, i32),
    forwards: (i32, i32, i32),
) -> bool {
    for (lz, row) in PORTAL_PATTERN.iter().enumerate() {
        for (lx, &cell) in row.iter().enumerate() {
            let Some(facing) = required_facing(cell) else {
                continue;
            };
            let pos = BlockPos::new(
                start.x + right.0 * lx as i32 + forwards.0 * lz as i32,
                start.y + right.1 * lx as i32 + forwards.1 * lz as i32,
                start.z + right.2 * lx as i32 + forwards.2 * lz as i32,
            );
            let state = world.state(pos);
            if crate::blocks::families::state::name(state) != "minecraft:end_portal_frame"
                || !crate::blocks::families::state::get_bool(state, "eye")
                || crate::blocks::families::state::get_dir(state, "facing") != Some(facing)
            {
                return false;
            }
        }
    }
    true
}

/// `Entity.blockPosition` of `pos`: the floored position.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's Mth.floor"
)]
fn block_pos_of(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}
