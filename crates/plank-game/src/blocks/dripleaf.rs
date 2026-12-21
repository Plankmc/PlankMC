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
//! The conversions (`updateShape`): a leaf with a leaf put on top becomes a stem (its own
//! facing and waterlogging kept, the tilt gone); a leaf whose support below goes becomes
//! air at once (dropping through the usual update-or-destroy); a stem that can no longer
//! survive — the support below or the stem/leaf above gone — schedules its tick one tick
//! out and then breaks with its drop. Bone-meal growth of the leaf and the stem lives in
//! [`crate::interaction::bone_meal`].

use plank_types::BlockPos;

use crate::blocks::families::state::{
    default_of, get, get_bool, get_dir, in_tag, is_water_source, name, with_bool, with_dir,
};
use crate::blocks::shape_update::ShapeUpdate;
use crate::entity::EntityRef;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::interaction::place_context::PlaceContext;
use crate::loot::random::RandomSource;
use crate::redstone::interact::play_sound;
use crate::redstone::signal::has_neighbor_signal;
use crate::world::events::SoundSource;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, destroy_block, relative};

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

    /// `Tilt.causesVibration`: every tilt but unstable vibrates when it is entered.
    pub const fn causes_vibration(self) -> bool {
        !matches!(self, Self::Unstable)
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

/// `BigDripleafStemBlock.canSurvive`: a stem or `#supports_big_dripleaf` below, and a
/// stem or the leaf above.
pub fn stem_can_survive(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = world.state(relative(pos, Direction::Down));
    let above = world.state(relative(pos, Direction::Up));
    (matches!(name(below), STEM) || in_tag(below, "minecraft:supports_big_dripleaf"))
        && matches!(name(above), STEM | LEAF)
}

/// `canSurvive` of a leaf or stem state at `pos`.
pub fn survives(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    if name(state) == STEM {
        stem_can_survive(world, pos)
    } else {
        can_survive(world, pos)
    }
}

/// `updateShape` of the leaf and its stem (see the module documentation). Water ticks
/// are scheduled here (the families' pre-schedule skips this family): the leaf only
/// when it stays, the stem either way, as in vanilla.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let pos = update.pos;
    if name(state) == STEM {
        if matches!(update.direction, Direction::Down | Direction::Up)
            && !stem_can_survive(world.as_dyn(), pos)
        {
            schedule_block_tick(world, pos, state, 1);
        }
        if get_bool(state, "waterlogged") {
            crate::blocks::families::schedule_water_tick(world, pos);
        }
        return state;
    }
    if update.direction == Direction::Down && !can_survive(world.as_dyn(), pos) {
        return 0;
    }
    if get_bool(state, "waterlogged") {
        crate::blocks::families::schedule_water_tick(world, pos);
    }
    if update.direction == Direction::Up && name(update.neighbor_state) == LEAF {
        return default_of(STEM).map_or(state, |stem| {
            crate::blocks::families::tier2_tools::with_properties_of(stem, state)
        });
    }
    state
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

/// `BigDripleafStemBlock.tick` (a stem that can no longer survive breaks with its drop)
/// and `BigDripleafBlock.tick`: the next tilt step, or the reset under a neighbour signal.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if name(state) == STEM {
        if !stem_can_survive(world.as_dyn(), pos) {
            destroy_block(world, pos, true, None, UPDATE_LIMIT);
        }
        return;
    }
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

/// `setTilt`: written with flags 2; a vibrating tilt that actually changed posts
/// `block_change` at the leaf centre with no actor and no state.
fn set_tilt(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, tilt: Tilt) -> u16 {
    let previous = Tilt::of(state);
    let tilted = crate::blocks::families::state::with(state, "tilt", tilt.value());
    world.set_block_default(pos, tilted, UpdateFlags::CLIENTS);
    if tilt.causes_vibration() && tilt != previous {
        world.post_game_event(
            crate::world::game_event::GameEvent::BLOCK_CHANGE,
            crate::world::game_event::block_center(pos),
            &crate::world::game_event::GameEventContext::default(),
        );
    }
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

    /// `setTilt` posts `block_change` (no actor, no state) when the new tilt causes
    /// vibration and actually changed: unstable is silent; partial, full and the reset
    /// to flat each post once at the leaf centre.
    #[test]
    fn dripleaf_tilt_posts_block_change() {
        use crate::world::game_event::{GameEvent, block_center};

        let mut world = MemoryWorld::new();
        let leaf = p(0, 64, 0);
        world.put(p(0, 63, 0), s("clay"));
        world.put(leaf, s("big_dripleaf"));
        world.listen(leaf, 16);
        world.add_player(PlayerFacts::standing(5, Vec3::new(0.5, 64.9375, 0.5)));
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
        assert_eq!(tilt(&world, leaf), Tilt::Unstable);
        assert!(
            world.take_game_events().is_empty(),
            "the unstable tilt causes no vibration"
        );
        world.step(10);
        assert_eq!(tilt(&world, leaf), Tilt::Partial);
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::BLOCK_CHANGE]
        );
        assert_eq!(posts[0].origin, block_center(leaf));
        assert_eq!(posts[0].context.source, None);
        world.step(10);
        assert_eq!(tilt(&world, leaf), Tilt::Full);
        assert_eq!(
            world
                .take_game_events()
                .iter()
                .map(|post| post.event)
                .collect::<Vec<_>>(),
            [GameEvent::BLOCK_CHANGE]
        );
        world.step(100);
        assert_eq!(tilt(&world, leaf), Tilt::None);
        assert_eq!(
            world
                .take_game_events()
                .iter()
                .map(|post| post.event)
                .collect::<Vec<_>>(),
            [GameEvent::BLOCK_CHANGE],
            "the reset to flat posts too"
        );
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

    fn state_with(block: &str, properties: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(&format!("minecraft:{block}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    /// A leaf with a leaf put on top becomes a stem (`updateShape` towards the leaf
    /// above), keeping facing and waterlogging; the new leaf keeps the facing below.
    #[test]
    fn leaf_above_turns_the_lower_leaf_into_a_stem() {
        let mut world = MemoryWorld::new();
        let leaf = p(0, 64, 0);
        world.put(p(0, 63, 0), s("clay"));
        world.put(
            leaf,
            state_with(
                "big_dripleaf",
                &[
                    ("facing", "east"),
                    ("waterlogged", "true"),
                    ("tilt", "partial"),
                ],
            ),
        );
        world.set_block_default(
            p(0, 65, 0),
            state_with("big_dripleaf", &[("facing", "east")]),
            UpdateFlags::ALL,
        );
        let stem = world.state(leaf);
        assert_eq!(name(stem), STEM);
        assert_eq!(get_dir(stem, "facing"), Some(Direction::East));
        assert!(crate::blocks::families::state::get_bool(
            stem,
            "waterlogged"
        ));
        assert_eq!(name(world.state(p(0, 65, 0))), LEAF);
    }

    /// A leaf that loses its support to below becomes air at once (`updateShape`),
    /// dropping its item through the update-or-destroy.
    #[test]
    fn leaf_without_support_below_breaks_with_its_drop() {
        let mut world = MemoryWorld::new();
        let leaf = p(0, 64, 0);
        world.put(p(0, 63, 0), s("clay"));
        world.put(leaf, s("big_dripleaf"));
        world.set_block_default(p(0, 63, 0), s("air"), UpdateFlags::ALL);
        assert_eq!(world.state(leaf), s("air"));
        let drops: Vec<BlockPos> = world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                crate::world::events::WorldEvent::DropResources { pos, .. } => Some(pos),
                _ => None,
            })
            .collect();
        assert_eq!(drops, [leaf]);
    }

    /// A stem whose support goes — the block below it, or the leaf above it — schedules
    /// its tick one tick out and then breaks with its drop; the leaf on top of a broken
    /// stem goes with it at once (also dropping).
    #[test]
    fn stem_breaks_a_tick_after_its_support_goes() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("clay"));
        world.put(
            p(0, 64, 0),
            state_with("big_dripleaf_stem", &[("facing", "east")]),
        );
        world.put(
            p(0, 65, 0),
            state_with("big_dripleaf", &[("facing", "east")]),
        );
        world.set_block_default(p(0, 63, 0), s("air"), UpdateFlags::ALL);
        assert_eq!(
            name(world.state(p(0, 64, 0))),
            STEM,
            "the stem waits for its tick"
        );
        world.step(1);
        assert_eq!(world.state(p(0, 64, 0)), s("air"));
        assert_eq!(
            world.state(p(0, 65, 0)),
            s("air"),
            "the leaf loses its stem"
        );
        let drops: Vec<BlockPos> = world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                crate::world::events::WorldEvent::DropResources { pos, .. } => Some(pos),
                _ => None,
            })
            .collect();
        assert_eq!(drops, [p(0, 64, 0), p(0, 65, 0)], "stem and leaf both drop");

        // Losing the leaf above breaks the stem the same way.
        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("clay"));
        world.put(
            p(0, 64, 0),
            state_with("big_dripleaf_stem", &[("facing", "east")]),
        );
        world.put(
            p(0, 65, 0),
            state_with("big_dripleaf", &[("facing", "east")]),
        );
        world.set_block_default(p(0, 65, 0), s("air"), UpdateFlags::ALL);
        world.step(1);
        assert_eq!(world.state(p(0, 64, 0)), s("air"));
    }

    /// Placing a big dripleaf item: on a stem the leaf takes the stem's facing (not the
    /// placer's), and on a leaf the lower leaf becomes a stem.
    #[test]
    fn placing_a_leaf_keeps_the_facing_below() {
        use plank_items::ItemStack;
        use plank_types::{GameMode, Vec3};

        use crate::blocks::sign::SignEditors;
        use crate::interaction::place_context::{Hand, Hit, Placer};
        use crate::interaction::use_on::{UseContext, use_item_on};
        use crate::loot::random::LegacyRandom;

        fn place_leaf(world: &mut MemoryWorld, below: BlockPos) {
            // The placer faces north; the stem below faces east.
            let who = Placer {
                entity_id: 7,
                uuid: 0xAB,
                mode: GameMode::Survival,
                yaw: 180.0,
                pitch: 90.0,
                eyes: Vec3::new(0.5, 66.62, 0.5),
                feet: Vec3::new(0.5, 65.0, 0.5),
                secondary_use: false,
                op_level: 0,
            };
            let mut held = ItemStack::of(
                plank_items::ItemId::from_name("minecraft:big_dripleaf").unwrap(),
                1,
            );
            let mut signs = SignEditors::new();
            let mut random = LegacyRandom::new(1);
            let mut hook = |_: &mut dyn BlockWorld, _: &Placer, _: BlockPos, _: u16| None;
            let mut context = UseContext {
                luck: 0.0,
                fall_flying: false,
                placer: &who,
                signs: &mut signs,
                random: &mut random,
                containers: &mut hook,
                sequences: None,
                hotbar: None,
            };
            let outcome = use_item_on(
                world,
                &mut context,
                Hand::Main,
                &mut held,
                &ItemStack::EMPTY,
                Hit {
                    pos: below,
                    face: Direction::Up,
                    location: Vec3::new(0.5, f64::from(below.y) + 1.0, 0.5),
                    inside: false,
                },
            );
            assert!(outcome.result.consumes_action(), "{outcome:?}");
        }

        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("clay"));
        world.put(
            p(0, 64, 0),
            state_with("big_dripleaf_stem", &[("facing", "east")]),
        );
        place_leaf(&mut world, p(0, 64, 0));
        let leaf = world.state(p(0, 65, 0));
        assert_eq!(name(leaf), LEAF);
        assert_eq!(get_dir(leaf, "facing"), Some(Direction::East));
        assert_eq!(
            name(world.state(p(0, 64, 0))),
            STEM,
            "the stem stays a stem"
        );

        let mut world = MemoryWorld::new();
        world.put(p(0, 63, 0), s("clay"));
        world.put(
            p(0, 64, 0),
            state_with("big_dripleaf", &[("facing", "east")]),
        );
        place_leaf(&mut world, p(0, 64, 0));
        assert_eq!(
            get_dir(world.state(p(0, 65, 0)), "facing"),
            Some(Direction::East)
        );
        assert_eq!(
            name(world.state(p(0, 64, 0))),
            STEM,
            "the lower leaf became a stem"
        );
    }
}
