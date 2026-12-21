//! Bells (M9 design D27): rung by a rising power edge or by a player's click on a ringing side.
//! Placement and shapes stay in `families::tier2_bell`.
//!
//! * `neighborChanged`: when the neighbour signal differs from `powered`, a rising edge rings
//!   the bell, then `powered` follows the signal (flags 3).
//! * `attemptToRing` (needs the bell's block entity): the block entity's `onHit` queues the
//!   block event `(1, direction)` (D8; the bell's own `facing` when rung by power, the clicked
//!   face when clicked), then `block.bell.use` plays at volume 2 for everyone.
//! * `triggerEvent`: event 1 with the bell's block entity there is sent; the shaking animation
//!   it starts and the bell's ticker are M9b.
//! * `useWithoutItem` (the design's "should"): a click on a side face below the top 3/16 that
//!   the attachment exposes rings it; any other click passes.

use plank_types::BlockPos;

use super::interact::play_sound;
use crate::blocks::families::state::{axis, get, get_bool, get_dir, is_horizontal, with_bool};
use crate::entity::EntityRef;
use crate::interaction::place_context::{Hit, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::redstone::signal::has_neighbor_signal;
use crate::world::block_events::block_event;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction};

/// The bell's block event: rung, with the hit direction as its parameter.
pub const EVENT_RING: i32 = 1;
/// The ring's volume.
const RING_VOLUME: f32 = 2.0;
/// `isProperHit`: clicks above this height of the block do not ring it.
const MAX_HIT_HEIGHT: f32 = 0.8124;

/// Whether the bell at `pos` has its block entity (`instanceof BellBlockEntity`).
fn has_bell_entity(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    match (
        world.block_entity(pos),
        plank_world::expected_block_entity(state),
    ) {
        (Some(entity), Some(kind)) => entity.kind == kind,
        _ => false,
    }
}

/// `neighborChanged` (bells): a rising edge rings; `powered` follows the signal (flags 3).
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    let signal = has_neighbor_signal(world.as_dyn(), pos);
    if signal == get_bool(state, "powered") {
        return;
    }
    if signal {
        attempt_to_ring(world, pos, None, None);
    }
    world.set_block_default(pos, with_bool(state, "powered", signal), UpdateFlags::ALL);
}

/// `attemptToRing(entity, level, pos, direction)`: with its block entity there, the bell
/// asks Paper's `BellRingEvent` (`source` is the ringing entity, `None` when none did; a
/// cancel does not ring), starts its shake (it queues the block event: `direction`, or its
/// `facing` when `None`), plays its sound and posts `block_change`. Returns whether it rang.
pub fn attempt_to_ring(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    direction: Option<Direction>,
    source: Option<EntityRef>,
) -> bool {
    let entity = source.map(EntityRef::id);
    let state = world.state(pos);
    if !has_bell_entity(world.as_dyn(), state, pos) {
        return false;
    }
    let direction = direction
        .or_else(|| get_dir(state, "facing"))
        .unwrap_or(Direction::North);
    // Paper's `BellRingEvent`: a cancel does not ring (the caller's click still swings).
    let scope = world.context_ref().hook_scope();
    let decision = world.context().hooks.ask(|hooks| {
        hooks.bell_ring(
            scope,
            &crate::hooks::BellRing {
                pos,
                direction,
                entity,
            },
        )
    });
    if decision.is_cancelled() {
        return false;
    }
    // `BellBlockEntity.onHit(direction)`: the shake starts (it queues the block event).
    crate::village::bell::on_hit(world, pos, direction);
    let data = i32::try_from(direction.ordinal()).unwrap_or(0);
    block_event(world, pos, state, EVENT_RING, data);
    play_sound(
        world,
        pos,
        "minecraft:block.bell.use",
        SoundSource::Blocks,
        RING_VOLUME,
        1.0,
        None,
    );
    let context = source.map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(GameEvent::BLOCK_CHANGE, block_center(pos), &context);
    // `BellBlock.onHit`: a player who rang the bell counts it.
    if let Some(EntityRef::Player(player)) = source {
        world
            .context()
            .award
            .award_stat(player, crate::award::stat::BELL_RING, 1);
    }
    true
}

/// `triggerEvent` (bells): the ring event is sent while the bell's block entity is there; it
/// restarts the block entity's shake and refreshes its nearby entities.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    if b0 != EVENT_RING || !has_bell_entity(world.as_dyn(), state, pos) {
        return false;
    }
    crate::village::bell::trigger(world, pos, crate::piston::from_3d_data(b1));
    true
}

/// `isProperHit`: a side face (not the top or bottom), below the top 3/16, on a side the
/// attachment exposes: a floor bell along its facing axis, a wall bell across it, a ceiling
/// bell on any side.
fn is_proper_hit(state: u16, face: Direction, click_y: f64) -> bool {
    if !is_horizontal(face) || click_y > f64::from(MAX_HIT_HEIGHT) {
        return false;
    }
    let Some(facing) = get_dir(state, "facing") else {
        return false;
    };
    match get(state, "attachment") {
        Some("floor") => axis(facing) == axis(face),
        Some("single_wall" | "double_wall") => axis(facing) != axis(face),
        Some("ceiling") => true,
        _ => false,
    }
}

/// `useWithoutItem` (bells): `onHit` with the side check; a proper hit rings the bell towards
/// the clicked face and succeeds (even without the block entity), any other click passes.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    hit: &Hit,
) -> InteractionResult {
    let click_y = hit.location.y - f64::from(hit.pos.y);
    if !is_proper_hit(state, hit.face, click_y) {
        return InteractionResult::Pass;
    }
    attempt_to_ring(
        world,
        hit.pos,
        Some(hit.face),
        Some(EntityRef::Player(placer.entity_id)),
    );
    InteractionResult::Success(SwingSource::Client)
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::redstone::interact::testing::{
        block_event_packets, clear_events, p, placer, s, set, sounds, sw,
    };
    use crate::world::block_events::BlockEventRecord;
    use crate::world::block_id;
    use crate::world::memory::MemoryWorld;

    fn ring(pos: BlockPos, direction: Direction) -> BlockEventRecord {
        BlockEventRecord {
            pos,
            block: block_id(s("bell")),
            b0: EVENT_RING,
            b1: i32::try_from(direction.ordinal()).unwrap(),
        }
    }

    #[test]
    fn bell_rings_on_rising_edge() {
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        let bell = p(0, 0, 0);
        set(
            &mut world,
            bell,
            sw("bell", &[("attachment", "floor"), ("facing", "west")]),
        );
        assert!(world.block_entity(bell).is_some());
        // Rising edge: the ring event (with the bell's facing) and the sound, then `powered`.
        set(&mut world, p(1, 0, 0), s("redstone_block"));
        assert!(get_bool(world.state(bell), "powered"));
        assert_eq!(
            world.context_ref().block_events.records(),
            [ring(bell, Direction::West)]
        );
        let heard = sounds(&world);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].name, "minecraft:block.bell.use");
        assert_eq!((heard[0].volume, heard[0].pitch), (2.0, 1.0));
        world.step(1);
        assert_eq!(
            block_event_packets(&world),
            [(bell, "minecraft:bell", 1, 4)]
        );
        // Falling edge: `powered` clears, nothing rings.
        clear_events(&mut world);
        set(&mut world, p(1, 0, 0), 0);
        assert!(!get_bool(world.state(bell), "powered"));
        assert!(world.context_ref().block_events.is_empty());
        assert!(sounds(&world).is_empty());
        // Without its block entity the bell does not ring, but `powered` still follows.
        world.take_block_entity(bell);
        set(&mut world, p(1, 0, 0), s("redstone_block"));
        assert!(get_bool(world.state(bell), "powered"));
        assert!(world.context_ref().block_events.is_empty());
        assert!(sounds(&world).is_empty());
    }

    #[test]
    fn bell_rings_when_clicked_on_a_ringing_side() {
        let mut world = MemoryWorld::new();
        let awards = crate::award::RecordingAwards::default();
        world.context().award = Box::new(awards.clone());
        let bell = p(0, 0, 0);
        let state = sw("bell", &[("attachment", "floor"), ("facing", "north")]);
        set(&mut world, bell, state);
        world.listen(bell, 16);
        let click = |face, y: f64| Hit {
            pos: bell,
            face,
            location: Vec3::new(0.5, y, 0.5),
            inside: false,
        };
        let who = placer();
        // A floor bell rings from the sides along its facing axis, below the top.
        assert_eq!(
            use_without_item(&mut world, &who, state, &click(Direction::East, 0.5)),
            InteractionResult::Pass
        );
        assert_eq!(
            use_without_item(&mut world, &who, state, &click(Direction::South, 0.9)),
            InteractionResult::Pass
        );
        assert_eq!(
            use_without_item(&mut world, &who, state, &click(Direction::Up, 0.5)),
            InteractionResult::Pass
        );
        assert!(world.context_ref().block_events.is_empty());
        assert!(world.game_events().is_empty());
        assert!(
            awards.log.lock().unwrap().is_empty(),
            "no ring, no statistic"
        );
        assert_eq!(
            use_without_item(&mut world, &who, state, &click(Direction::South, 0.8)),
            InteractionResult::Success(SwingSource::Client)
        );
        assert_eq!(
            world.context_ref().block_events.records(),
            [ring(bell, Direction::South)]
        );
        // `BellBlock.onHit`: the player's ring counts bell_ring once.
        assert_eq!(
            awards.log.lock().unwrap().as_slice(),
            ["stat:7:minecraft:bell_ring:1"]
        );
        // GX: the ring posts `block_change` with the player.
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(7)));
        assert!(is_proper_hit(
            sw(
                "bell",
                &[("attachment", "single_wall"), ("facing", "north")]
            ),
            Direction::East,
            0.1
        ));
        assert!(is_proper_hit(
            sw("bell", &[("attachment", "ceiling"), ("facing", "north")]),
            Direction::North,
            0.1
        ));
    }

    #[test]
    fn trigger_needs_the_ring_event_and_the_block_entity() {
        let mut world = MemoryWorld::new();
        let bell = p(0, 0, 0);
        let state = s("bell");
        set(&mut world, bell, state);
        assert!(trigger_event(&mut world, state, bell, EVENT_RING, 2));
        assert!(!trigger_event(&mut world, state, bell, 0, 2));
        world.take_block_entity(bell);
        assert!(!trigger_event(&mut world, state, bell, EVENT_RING, 2));
    }

    #[test]
    fn m11e_seam_bell_ring_hook_records_and_cancels() {
        use std::sync::Arc;

        use crate::hooks::HookId;
        use crate::hooks::recording::{Answer, RecordingHooks};

        let mut world = MemoryWorld::new();
        let hooks = Arc::new(RecordingHooks::new());
        world.context().hooks = hooks.clone();
        let bell = p(0, 0, 0);
        set(
            &mut world,
            bell,
            sw("bell", &[("attachment", "floor"), ("facing", "north")]),
        );
        // With hooks that allow, the bell rings and the call is recorded.
        assert!(attempt_to_ring(
            &mut world,
            bell,
            Some(Direction::South),
            None
        ));
        assert_eq!(hooks.calls_of(HookId::BellRing).len(), 1);
        // A cancelled `BellRingEvent` refuses the ring: no block event and no sound.
        clear_events(&mut world);
        let events_before = world.context_ref().block_events.records().len();
        hooks.answer(HookId::BellRing, Answer::Cancel);
        assert!(!attempt_to_ring(
            &mut world,
            bell,
            Some(Direction::South),
            None
        ));
        assert_eq!(
            world.context_ref().block_events.records().len(),
            events_before
        );
        assert!(sounds(&world).is_empty());
        assert_eq!(hooks.calls_of(HookId::BellRing).len(), 2);
    }
}
