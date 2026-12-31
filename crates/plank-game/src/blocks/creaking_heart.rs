//! Creaking hearts (M11c2 CK): the block of the creaking heart block entity
//! ([`crate::block_entity::creaking_heart`]).
//!
//! The block has an `axis`, a `creaking_heart_state` (uprooted, dormant, awake) and a
//! `natural` flag. Its placement takes the clicked face's axis and updates the state: a heart
//! between pale oak logs of its axis becomes awake while `gameplay/creaking_active` (the day
//! timeline: true at night), dormant otherwise; without logs it stays uprooted. A shape update
//! schedules a tick one tick later, which updates the state again.
//!
//! Destroying it removes its protector first ([`crate::block_entity::creaking_heart`]): a
//! player's or an explosion's destroy kills the creaking (the twitch death) and pops 20 to 24
//! experience for a `natural` heart; any other removal tears it down. The comparator output is
//! the block entity's signal (the distance to the linked creaking).

use plank_types::BlockPos;

use super::families::state::{Axis, get, get_bool, in_static_tag, with};
use super::shape_update::ShapeUpdate;
use crate::block_entity::creaking_heart;
use crate::entity::EntityRef;
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use crate::world::explosion::{ExplosionDrops, ExplosionParams, default_on_explosion_hit};
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, flags::UpdateFlags};

/// The block's name.
pub const NAME: &str = "minecraft:creaking_heart";
/// The state property of the heart.
pub const STATE: &str = "creaking_heart_state";
/// The state property of the axis.
pub const AXIS: &str = "axis";
/// The state property of a naturally generated heart.
pub const NATURAL: &str = "natural";
/// The block tag of the logs a heart needs.
pub const PALE_OAK_LOGS: &str = "minecraft:pale_oak_logs";

/// `CreakingHeartState.UPROOTED`'s name.
pub const UPROOTED: &str = "uprooted";
/// `CreakingHeartState.DORMANT`'s name.
pub const DORMANT: &str = "dormant";
/// `CreakingHeartState.AWAKE`'s name.
pub const AWAKE: &str = "awake";

/// Whether `state` is a creaking heart.
pub fn is_heart(state: u16) -> bool {
    super::families::state::name(state) == NAME
}

/// The `creaking_heart_state` of `state`.
pub fn heart_state(state: u16) -> &'static str {
    get(state, STATE).unwrap_or(UPROOTED)
}

/// Whether `state` is uprooted.
pub fn is_uprooted(state: u16) -> bool {
    heart_state(state) == UPROOTED
}

/// Whether `state` is natural.
pub fn is_natural(state: u16) -> bool {
    get_bool(state, NATURAL)
}

/// The `Axis` of `state`.
fn state_axis(state: u16) -> Axis {
    match get(state, AXIS) {
        Some("x") => Axis::X,
        Some("z") => Axis::Z,
        _ => Axis::Y,
    }
}

/// The two directions along `axis`.
fn axis_directions(axis: Axis) -> [Direction; 2] {
    match axis {
        Axis::X => [Direction::West, Direction::East],
        Axis::Y => [Direction::Down, Direction::Up],
        Axis::Z => [Direction::North, Direction::South],
    }
}

/// `CreakingHeartBlock.hasRequiredLogs`: both neighbours along the axis are pale oak logs
/// with the same axis.
pub fn has_required_logs(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let axis = state_axis(state).name();
    axis_directions(state_axis(state))
        .into_iter()
        .all(|direction| {
            let neighbour = world.state(crate::world::relative(pos, direction));
            in_static_tag(neighbour, PALE_OAK_LOGS) && get(neighbour, AXIS) == Some(axis)
        })
}

/// `getStateForPlacement`'s state part: a heart between logs becomes awake or dormant.
pub fn placement_state(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    update_state(world, state, pos)
}

/// `CreakingHeartBlock.updateState`: an uprooted heart between logs takes the active state.
pub fn update_state(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let has_logs = has_required_logs(world, state, pos);
    if has_logs && is_uprooted(state) {
        let active = world.context_ref().environment.creaking_active;
        with(state, STATE, if active { AWAKE } else { DORMANT })
    } else {
        state
    }
}

/// `updateShape`: schedules the 1-tick check tick, keeps the state.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    schedule_block_tick(world, update.pos, update.state, 1);
    update.state
}

/// The scheduled `tick`: the state update.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let new_state = update_state(world.as_dyn(), state, pos);
    if new_state != state {
        world.set_block_default(pos, new_state, UpdateFlags::ALL);
    }
}

/// `playerWillDestroy`: the protector is killed by the player and a natural heart awards
/// experience.
pub fn player_will_destroy(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    let source = DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: Some(EntityRef::Player(player)),
        causing: Some(EntityRef::Player(player)),
        position: None,
    };
    creaking_heart::with_heart(world, pos, |world, heart| {
        creaking_heart::remove_protector(world, pos, heart, Some(&source));
    });
    award_experience(world, state, pos, player);
}

/// `tryAwardExperience`: a natural heart pops 20 to 24 experience at its position.
fn award_experience(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    if !is_natural(state) {
        return;
    }
    let Some(facts) = world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
    else {
        return;
    };
    if facts.spectator {
        return;
    }
    let amount = world.context().random.next_int_bounded(5) + 20;
    let center = plank_types::Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    crate::entity::orb::award(world, center, amount);
}

/// `onExplosionHit`: the protector is killed by the explosion's damage source and a natural
/// heart destroyed by a player's explosion awards experience.
pub fn on_explosion_hit(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    explosion: &ExplosionParams,
    drops: &mut ExplosionDrops,
) {
    // `shouldAffectBlocklikeEntities`: only destructive explosions reach the protector.
    let affects_blocks = matches!(
        explosion.interaction,
        crate::world::explosion::BlockInteraction::Destroy
            | crate::world::explosion::BlockInteraction::DestroyWithDecay
    );
    if affects_blocks {
        let source = explosion
            .damage_source
            .clone()
            .unwrap_or_else(|| DamageSource::of("minecraft:explosion"));
        creaking_heart::with_heart(world, pos, |world, heart| {
            creaking_heart::remove_protector(world, pos, heart, Some(&source));
        });
        if let Some(EntityRef::Player(player)) = explosion.source {
            award_experience(world, state, pos, player);
        }
    }
    default_on_explosion_hit(world, state, pos, explosion, drops);
}

/// `preRemoveSideEffects`: the protector is torn down when the heart goes.
pub fn pre_remove_side_effects(world: &mut dyn BlockWorld, pos: BlockPos) {
    creaking_heart::with_heart(world, pos, |world, heart| {
        creaking_heart::remove_protector(world, pos, heart, None);
    });
}

/// `getAnalogOutputSignal`: 0 while uprooted, else the block entity's signal.
pub fn analog_output(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    if is_uprooted(state) {
        return 0;
    }
    creaking_heart::output_signal(world, pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn heart(properties: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(NAME)
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn log(axis: &str) -> u16 {
        plank_data::blocks::block("minecraft:pale_oak_log")
            .unwrap()
            .state_with(&[("axis", axis)])
            .unwrap()
    }

    #[test]
    fn required_logs_follow_the_axis() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let state = heart(&[(AXIS, "y"), (STATE, "uprooted")]);
        assert!(!has_required_logs(&world, state, pos));
        for direction in [Direction::Down, Direction::Up] {
            world.put(crate::world::relative(pos, direction), log("y"));
        }
        assert!(has_required_logs(&world, state, pos));
        // A log of another axis does not count.
        world.put(BlockPos::new(0, 65, 0), log("x"));
        assert!(!has_required_logs(&world, state, pos));
        world.put(BlockPos::new(0, 65, 0), log("y"));
        // Nor does a log off the axis.
        world.put(BlockPos::new(1, 64, 0), log("y"));
        assert!(has_required_logs(&world, state, pos));
        // An x heart needs the logs west and east.
        let x_state = heart(&[(AXIS, "x"), (STATE, "uprooted")]);
        assert!(!has_required_logs(&world, x_state, pos));
        world.put(BlockPos::new(-1, 64, 0), log("x"));
        world.put(BlockPos::new(1, 64, 0), log("x"));
        assert!(has_required_logs(&world, x_state, pos));
    }

    #[test]
    fn state_updates_from_logs_and_time() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let state = heart(&[(AXIS, "y"), (STATE, "uprooted")]);
        world.context().environment.day_time = 18_000;
        world.context().environment.creaking_active = true;
        assert_eq!(update_state(&world, state, pos), state);
        world.put(BlockPos::new(0, 63, 0), log("y"));
        world.put(BlockPos::new(0, 65, 0), log("y"));
        let awake = update_state(&world, state, pos);
        assert_eq!(heart_state(awake), AWAKE);
        world.context().environment.creaking_active = false;
        let dormant = update_state(&world, state, pos);
        assert_eq!(heart_state(dormant), DORMANT);
        // An awake heart keeps its state.
        assert_eq!(update_state(&world, awake, pos), awake);
    }
}
