//! Big dripleaf (M10 design D39): placement of the leaf, the tilt under an entity on top
//! (`entity_inside` with the tilt schedule: unstable, partial, full) and its reset by
//! redstone; the tilt shapes come from the probe's table. The projectile tilt comes with
//! M10b.
//!
//! * Placement: on a big dripleaf, its stem or `#supports_big_dripleaf` (otherwise refused);
//!   on a dripleaf it keeps the one below's facing, else it faces the placer; waterlogged in a
//!   water source.
//! * An entity on the ground on an untilted leaf, its feet above `y + 11/16`, with no
//!   neighbour signal, makes it unstable (flags 2, no sound) and schedules the next step: 10
//!   ticks to partial, 10 more to full (each with the tilt-down sound), 100 more back to none
//!   (the tilt-up sound). A neighbour signal resets it at its tick or when a neighbour changes.
//!   Sounds: volume 1, pitch `0.8 + 0.4 × nextFloat` from the level random.
//!
//! Not here: turning a leaf into a stem when a leaf is placed on top, and dropping a leaf
//! whose support goes (`updateShape`, not routed to this module: see the M10 W4 RS hand-off).

use plank_types::BlockPos;

use crate::blocks::families::state::{
    get, get_dir, in_tag, is_water_source, name, with_bool, with_dir,
};
use crate::entity::EntityRef;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::interaction::place_context::PlaceContext;
use crate::loot::random::RandomSource;
use crate::redstone::interact::play_sound;
use crate::redstone::signal::has_neighbor_signal;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, relative};

const LEAF: &str = "minecraft:big_dripleaf";
const DOWN: &str = "minecraft:block.big_dripleaf.tilt_down";
const STEM: &str = "minecraft:big_dripleaf_stem";

/// The feet must be above this share of the block (`0.6875F`).
const TILT_HEIGHT: f32 = 0.6875;

/// `Tilt`: the leaf's tilt states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tilt {
    /// Flat.
    None,
    /// About to tilt.
    Unstable,
    /// Half tilted.
    Partial,
    /// Fully tilted.
    Full,
}

impl Tilt {
    /// The `tilt` property value.
    pub const fn value(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Unstable => "unstable",
            Self::Partial => "partial",
            Self::Full => "full",
        }
    }

    /// `DELAY_UNTIL_NEXT_TILT_STATE`: the ticks before the next step (`None` for flat).
    pub const fn delay(self) -> Option<i32> {
        match self {
            Self::None => None,
            Self::Unstable | Self::Partial => Some(10),
            Self::Full => Some(100),
        }
    }

    /// The tilt of a big dripleaf state.
    pub fn of(state: u16) -> Self {
        match get(state, "tilt") {
            Some("unstable") => Self::Unstable,
            Some("partial") => Self::Partial,
            Some("full") => Self::Full,
            _ => Self::None,
        }
    }
}

/// `BigDripleafBlock.canSurvive`: on a big dripleaf, its stem or `#supports_big_dripleaf`.
pub fn can_survive(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = world.state(relative(pos, Direction::Down));
    matches!(name(below), LEAF | STEM) || in_tag(below, "minecraft:supports_big_dripleaf")
}

/// `BigDripleafBlock.getStateForPlacement` for the default state `default`; `None` refuses
/// the placement (no support). The stem has no item, so its default state stands.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    default: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    if name(default) != LEAF {
        return Some(default);
    }
    let pos = context.clicked_pos();
    if !can_survive(world, pos) {
        return None;
    }
    let below = world.state(relative(pos, Direction::Down));
    let facing = if matches!(name(below), LEAF | STEM) {
        get_dir(below, "facing").unwrap_or(Direction::North)
    } else {
        context.horizontal_direction().opposite()
    };
    let state = with_dir(default, "facing", facing);
    Some(with_bool(
        state,
        "waterlogged",
        is_water_source(world.state(pos)),
    ))
}

/// `canEntityTilt`: on the ground with the feet above `y + 0.6875`.
fn can_entity_tilt(world: &dyn BlockWorld, pos: BlockPos, entity: EntityRef) -> bool {
    let (on_ground, y) = match entity {
        EntityRef::Stored(id) => match world.context_ref().entities.get(id) {
            Some(record) => (record.base.on_ground, record.base.pos.y),
            None => return false,
        },
        EntityRef::Player(id) => match world.players().iter().find(|f| f.entity_id == id) {
            Some(facts) => (facts.on_ground, facts.feet.y),
            None => return false,
        },
    };
    on_ground && y > f64::from(pos.y) + f64::from(TILT_HEIGHT)
}

/// `BigDripleafBlock.entityInside`: an entity on the leaf starts the tilt.
pub fn entity_inside(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: EntityRef,
    precise: bool,
    collector: &mut InsideEffectCollector,
) {
    let _ = (precise, collector);
    if name(state) == LEAF
        && Tilt::of(state) == Tilt::None
        && can_entity_tilt(world.as_dyn(), pos, entity)
        && !has_neighbor_signal(world.as_dyn(), pos)
    {
        set_tilt_and_schedule(world, state, pos, Tilt::Unstable, None);
    }
}

/// `BigDripleafBlock.tick`: the next tilt step, or the reset under a neighbour signal.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if name(state) != LEAF {
        return;
    }
    if has_neighbor_signal(world.as_dyn(), pos) {
        reset_tilt(world, state, pos);
        return;
    }
    match Tilt::of(state) {
        Tilt::Unstable => set_tilt_and_schedule(world, state, pos, Tilt::Partial, Some(DOWN)),
        Tilt::Partial => set_tilt_and_schedule(world, state, pos, Tilt::Full, Some(DOWN)),
        Tilt::Full => reset_tilt(world, state, pos),
        Tilt::None => {}
    }
}

/// `BigDripleafBlock.neighborChanged`: a neighbour signal resets the tilt.
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if name(state) == LEAF && has_neighbor_signal(world.as_dyn(), pos) {
        reset_tilt(world, state, pos);
    }
}

/// `setTiltAndScheduleTick`.
fn set_tilt_and_schedule(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    tilt: Tilt,
    sound: Option<&str>,
) {
    let tilted = set_tilt(world, state, pos, tilt);
    if let Some(sound) = sound {
        play_tilt_sound(world, pos, sound);
    }
    if let Some(delay) = tilt.delay() {
        schedule_block_tick(world, pos, tilted, delay);
    }
}

/// `resetTilt`: flat again, with the tilt-up sound when it was tilted.
fn reset_tilt(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    set_tilt(world, state, pos, Tilt::None);
    if Tilt::of(state) != Tilt::None {
        play_tilt_sound(world, pos, "minecraft:block.big_dripleaf.tilt_up");
    }
}

/// `setTilt`: written with flags 2 (the vibration game event has no listener in Plank).
fn set_tilt(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, tilt: Tilt) -> u16 {
    let tilted = crate::blocks::families::state::with(state, "tilt", tilt.value());
    world.set_block_default(pos, tilted, UpdateFlags::CLIENTS);
    tilted
}

/// `playTiltSound`: volume 1, pitch `Mth.randomBetween(random, 0.8, 1.2)`.
fn play_tilt_sound(world: &mut dyn BlockWorld, pos: BlockPos, sound: &str) {
    let pitch = world.context().random.next_float() * (1.2 - 0.8) + 0.8;
    play_sound(world, pos, sound, SoundSource::Blocks, 1.0, pitch, None);
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::redstone::interact::testing::{clear_events, p, s, sound_names};
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;

    fn tilt(world: &MemoryWorld, pos: BlockPos) -> Tilt {
        Tilt::of(world.state(pos))
    }

    /// D39: a player on the leaf: unstable at once (no sound), partial 10 ticks later, full 10
    /// after that (tilt-down sounds), flat again 100 later (tilt-up); a player not high
    /// enough, or a powered leaf, does nothing.
    #[test]
    fn dripleaf_tilt_schedule() {
        let mut world = MemoryWorld::new();
        let leaf = p(0, 64, 0);
        world.put(p(0, 63, 0), s("clay"));
        world.put(leaf, s("big_dripleaf"));
        // Feet below 11/16: nothing.
        world.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.5, 0.5)));
        let mut collector = InsideEffectCollector::new();
        let state = world.state(leaf);
        entity_inside(
            &mut world,
            state,
            leaf,
            EntityRef::Player(5),
            false,
            &mut collector,
        );
        assert_eq!(tilt(&world, leaf), Tilt::None);
        world.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.9375, 0.5)));
        entity_inside(
            &mut world,
            state,
            leaf,
            EntityRef::Player(5),
            false,
            &mut collector,
        );
        assert_eq!(tilt(&world, leaf), Tilt::Unstable);
        assert!(sound_names(&world).is_empty());
        world.step(9);
        assert_eq!(tilt(&world, leaf), Tilt::Unstable);
        world.step(1);
        assert_eq!(tilt(&world, leaf), Tilt::Partial);
        world.step(10);
        assert_eq!(tilt(&world, leaf), Tilt::Full);
        assert_eq!(
            sound_names(&world),
            [
                "minecraft:block.big_dripleaf.tilt_down",
                "minecraft:block.big_dripleaf.tilt_down"
            ]
        );
        clear_events(&mut world);
        world.step(99);
        assert_eq!(tilt(&world, leaf), Tilt::Full);
        world.step(1);
        assert_eq!(tilt(&world, leaf), Tilt::None);
        assert_eq!(
            sound_names(&world),
            ["minecraft:block.big_dripleaf.tilt_up"]
        );

        // A powered leaf does not tilt; a signal resets a tilted one.
        world.put(p(1, 64, 0), s("redstone_block"));
        let state = world.state(leaf);
        entity_inside(
            &mut world,
            state,
            leaf,
            EntityRef::Player(5),
            false,
            &mut collector,
        );
        assert_eq!(tilt(&world, leaf), Tilt::None);
        world.put(p(1, 64, 0), s("air"));
        entity_inside(
            &mut world,
            state,
            leaf,
            EntityRef::Player(5),
            false,
            &mut collector,
        );
        assert_eq!(tilt(&world, leaf), Tilt::Unstable);
        world.put(p(1, 64, 0), s("redstone_block"));
        let state = world.state(leaf);
        neighbor_changed(&mut world, state, leaf);
        assert_eq!(tilt(&world, leaf), Tilt::None);
    }

    /// The leaf's support: a dripleaf, a stem or `#supports_big_dripleaf`.
    #[test]
    fn dripleaf_support() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("clay"));
        assert!(can_survive(&world, p(0, 64, 0)));
        world.put(p(0, 63, 0), s("big_dripleaf_stem"));
        assert!(can_survive(&world, p(0, 64, 0)));
        world.put(p(0, 63, 0), s("glass"));
        assert!(!can_survive(&world, p(0, 64, 0)));
    }
}
