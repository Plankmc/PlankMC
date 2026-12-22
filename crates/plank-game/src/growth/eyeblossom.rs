//! Eyeblossoms and potted eyeblossoms opening and closing (design D12 and its S5 amendment;
//! package PL, GR §1.5).
//!
//! On a random tick, and for eyeblossoms also on a scheduled tick, the block compares itself
//! with the `gameplay/eyeblossom_open` attribute
//! ([`Environment::eyeblossom_open`](crate::world::Environment::eyeblossom_open); neither
//! open nor closed keeps the block as it is). On a difference:
//!
//! 1. the block swaps to the other kind (`setBlockAndUpdate`); an eyeblossom, not a potted
//!    one, then posts `block_change` with the state it had;
//! 2. the trail particle goes out ([`WorldEvent::Particles`]): one particle at the block
//!    centre, no spread or speed, towards a target drawn from the tick's random (a lifetime
//!    `0.5 + next_double()`, then a velocity of `next_double() − 0.5`, `next_double() + 1`,
//!    `next_double() − 0.5`; the duration is the lifetime in ticks), coloured `0xfc7812` when
//!    opening and `0x5f5f5f` when closing;
//! 3. an eyeblossom schedules a tick for every block of its old kind in the 7×5×7 box around
//!    it, at `next_int_between_inclusive(⌊5d⌋, ⌊10d⌋)` of the same random (d the distance),
//!    in vanilla's scan order (by section x, z, then y; inside a section by y, z, x); a
//!    position with a pending tick keeps it. Potted eyeblossoms do not cascade;
//! 4. the switch sound plays (block source, volume 1, pitch 1): `open_long` / `close_long`
//!    on a random tick, `open` / `close` on a scheduled one.
//!
//! The particle and the sound go out during the tick, the block change with the tick's
//! broadcast (S5). A random tick draws from the random-tick random, a scheduled tick from the
//! level random, as vanilla passes them (the cascade delays included).

use plank_types::BlockPos;

use crate::blocks::families::state::{default_of, name};
use crate::blocks::sign::play_block_sound;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::{Particle, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::random::SimpleRandom;
use crate::world::ticks::schedule_block_tick;

/// The trail colour of an eyeblossom opening.
pub const OPEN_COLOR: i32 = 0x00fc_7812;
/// The trail colour of an eyeblossom closing.
pub const CLOSE_COLOR: i32 = 0x005f_5f5f;
/// The cascade box's half width on x and z.
const RANGE_XZ: i32 = 3;
/// The cascade box's half height.
const RANGE_Y: i32 = 2;

const OPEN: &str = "minecraft:open_eyeblossom";
const CLOSED: &str = "minecraft:closed_eyeblossom";
const POTTED_OPEN: &str = "minecraft:potted_open_eyeblossom";
const POTTED_CLOSED: &str = "minecraft:potted_closed_eyeblossom";

/// Which random a tick draws from.
enum Draws<'r> {
    /// The random tick's random.
    Tick(&'r mut SimpleRandom),
    /// The level random (scheduled ticks), read from the world at each draw.
    Level,
}

impl Draws<'_> {
    fn next_double(&mut self, world: &mut dyn BlockWorld) -> f64 {
        match self {
            Self::Tick(random) => random.next_double(),
            Self::Level => world.context().random.next_double(),
        }
    }

    /// `nextIntBetweenInclusive(min, max)`.
    fn next_int_between_inclusive(
        &mut self,
        world: &mut dyn BlockWorld,
        min: i32,
        max: i32,
    ) -> i32 {
        match self {
            Self::Tick(random) => random.next_int_between_inclusive(min, max),
            Self::Level => world.context().random.next_int_between_inclusive(min, max),
        }
    }
}

/// An eyeblossom state: open or not, potted or not.
fn kind(state: u16) -> Option<(bool, bool)> {
    match name(state) {
        OPEN => Some((true, false)),
        CLOSED => Some((false, false)),
        POTTED_OPEN => Some((true, true)),
        POTTED_CLOSED => Some((false, true)),
        _ => None,
    }
}

/// The random tick of eyeblossoms and potted eyeblossoms; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if let Some(open) = try_swap(world, state, pos, &mut Draws::Tick(random)) {
        let sound = if open {
            "minecraft:block.eyeblossom.open_long"
        } else {
            "minecraft:block.eyeblossom.close_long"
        };
        play_block_sound(world, pos, sound);
    }
}

/// The scheduled tick of eyeblossoms (a cascade); potted eyeblossoms have none. See the module
/// documentation.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if kind(state).is_none_or(|(_, potted)| potted) {
        return;
    }
    if let Some(open) = try_swap(world, state, pos, &mut Draws::Level) {
        let sound = if open {
            "minecraft:block.eyeblossom.open"
        } else {
            "minecraft:block.eyeblossom.close"
        };
        play_block_sound(world, pos, sound);
    }
}

/// Steps 1–3 of the module documentation; `Some(open)` (the new kind) when it swapped.
fn try_swap(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    draws: &mut Draws<'_>,
) -> Option<bool> {
    let (open, potted) = kind(state)?;
    let should_open = world
        .context_ref()
        .environment
        .eyeblossom_open
        .unwrap_or(open);
    if should_open == open {
        return None;
    }
    let swapped = match (should_open, potted) {
        (true, false) => OPEN,
        (false, false) => CLOSED,
        (true, true) => POTTED_OPEN,
        (false, true) => POTTED_CLOSED,
    };
    world.set_block_default(pos, default_of(swapped)?, UpdateFlags::ALL);
    if !potted {
        world.post_game_event(
            GameEvent::BLOCK_CHANGE,
            block_center(pos),
            &GameEventContext::of_state(state),
        );
    }
    trail(world, pos, should_open, draws);
    if !potted {
        cascade(world, state, pos, draws);
    }
    Some(should_open)
}

/// `Type.spawnTransformParticle`.
fn trail(world: &mut dyn BlockWorld, pos: BlockPos, open: bool, draws: &mut Draws<'_>) {
    let centre = [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ];
    let lifetime = 0.5 + draws.next_double(world);
    let velocity = [
        draws.next_double(world) - 0.5,
        draws.next_double(world) + 1.0,
        draws.next_double(world) - 0.5,
    ];
    let target = [
        centre[0] + velocity[0] * lifetime,
        centre[1] + velocity[1] * lifetime,
        centre[2] + velocity[2] * lifetime,
    ];
    // The lifetime is below 1.5, so the duration fits.
    #[allow(clippy::cast_possible_truncation)]
    let duration = (20.0 * lifetime) as i32;
    world.context().events.push(WorldEvent::Particles {
        particle: Particle::Trail {
            target,
            color: if open { OPEN_COLOR } else { CLOSE_COLOR },
            duration,
        },
        override_limiter: false,
        always_show: false,
        pos: centre,
        dist: [0.0; 3],
        max_speed: [0.0; 3],
        count: 1,
    });
}

/// Schedules a tick for every block in the box that is still `state` (the old kind).
fn cascade(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, draws: &mut Draws<'_>) {
    for nearby in scan_order(world.as_dyn(), pos) {
        if world.state(nearby) != state {
            continue;
        }
        let distance = f64::from(nearby_dist_sqr(pos, nearby)).sqrt();
        // Distances in the box are below 5, so the bounds fit.
        #[allow(clippy::cast_possible_truncation)]
        let (min, max) = ((distance * 5.0) as i32, (distance * 10.0) as i32);
        let delay = draws.next_int_between_inclusive(world, min, max);
        schedule_block_tick(world, nearby, state, delay);
    }
}

fn nearby_dist_sqr(a: BlockPos, b: BlockPos) -> i32 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

/// The positions of the box around `pos` inside the world, in `BlockScanUtils`' order.
fn scan_order(world: &dyn BlockWorld, pos: BlockPos) -> Vec<BlockPos> {
    let (min_x, max_x) = (pos.x - RANGE_XZ, pos.x + RANGE_XZ);
    let (min_z, max_z) = (pos.z - RANGE_XZ, pos.z + RANGE_XZ);
    let min_y = (pos.y - RANGE_Y).max(world.min_y());
    let max_y = (pos.y + RANGE_Y).min(world.min_y() + world.height() - 1);
    let mut out = Vec::new();
    for section_x in (min_x >> 4)..=(max_x >> 4) {
        for section_z in (min_z >> 4)..=(max_z >> 4) {
            for section_y in (min_y >> 4)..=(max_y >> 4) {
                let y_range = (min_y.max(section_y << 4))..=(max_y.min((section_y << 4) + 15));
                for y in y_range {
                    for z in min_z.max(section_z << 4)..=max_z.min((section_z << 4) + 15) {
                        for x in min_x.max(section_x << 4)..=max_x.min((section_x << 4) + 15) {
                            out.push(BlockPos::new(x, y, z));
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::blocks::sign::sound_id;
    use crate::loot::random::LegacyRandom;
    use crate::world::block_id;
    use crate::world::events::SoundSource;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    /// The pending block ticks typed by `state`'s block, `(position, delay)` in no order.
    fn pending(world: &MemoryWorld, pos: BlockPos, state: u16) -> Option<i64> {
        world
            .ticks(pos)?
            .blocks
            .scheduled()
            .iter()
            .find(|tick| tick.pos == pos && tick.kind == block_id(state))
            .map(|tick| tick.trigger_tick - world.game_time())
    }

    /// Grass at y 63 and closed eyeblossoms at the given positions (y 64), the attribute open.
    fn field(blossoms: &[BlockPos]) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        world.context().rules.random_tick_speed = 0;
        for x in 0..16 {
            for z in 0..16 {
                world.put(p(x, 63, z), s("grass_block"));
            }
        }
        for at in blossoms {
            world.put(*at, s("closed_eyeblossom"));
        }
        world.context().environment.eyeblossom_open = Some(true);
        world
    }

    fn events(world: &MemoryWorld) -> &[WorldEvent] {
        world.context_ref().events.events()
    }

    #[test]
    fn eyeblossom_swap_cascade_delays() {
        let first = p(8, 64, 8);
        let near = [p(9, 64, 8), p(8, 64, 10), p(11, 64, 11), p(5, 65, 6)];
        let outside = p(12, 64, 8);
        let mut all = vec![first, outside];
        all.extend(near);
        let mut world = field(&all);
        world.put(p(5, 64, 6), s("dirt"));
        world.put(p(9, 64, 9), s("potted_closed_eyeblossom"));
        world.put(p(7, 64, 7), s("open_eyeblossom"));

        // The random tick swaps the first one and schedules the closed eyeblossoms in its box
        // (not the open one, not the potted one, not the one 4 blocks away), each at
        // next_int_between_inclusive(⌊5d⌋, ⌊10d⌋) in scan order, after the particle's four draws.
        let mut random = SimpleRandom::new(99);
        let mut expected = random.clone();
        random_tick_at(&mut world, first, &mut random);
        assert_eq!(world.state(first), s("open_eyeblossom"));
        for _ in 0..4 {
            expected.next_double();
        }
        // Scan order inside one section: by y, then z, then x.
        let scanned = [p(9, 64, 8), p(8, 64, 10), p(11, 64, 11), p(5, 65, 6)];
        for at in scanned {
            let d = f64::from(nearby_dist_sqr(first, at)).sqrt();
            #[allow(clippy::cast_possible_truncation)]
            let (min, max) = ((d * 5.0) as i32, (d * 10.0) as i32);
            let delay = i64::from(RandomSource::next_int_between_inclusive(
                &mut expected,
                min,
                max,
            ));
            assert_eq!(
                pending(&world, at, s("closed_eyeblossom")),
                Some(delay),
                "{at:?}"
            );
            assert!((i64::from(min)..=i64::from(max)).contains(&delay));
        }
        assert_eq!(random, expected);
        assert_eq!(pending(&world, outside, s("closed_eyeblossom")), None);
        assert_eq!(
            pending(&world, p(9, 64, 9), s("potted_closed_eyeblossom")),
            None
        );
        assert_eq!(pending(&world, p(7, 64, 7), s("open_eyeblossom")), None);

        // A second swap nearby does not move a pending tick.
        let before = pending(&world, p(9, 64, 8), s("closed_eyeblossom"));
        world.put(p(10, 64, 8), s("closed_eyeblossom"));
        random_tick_at(&mut world, p(10, 64, 8), &mut SimpleRandom::new(5));
        assert_eq!(pending(&world, p(9, 64, 8), s("closed_eyeblossom")), before);

        // The scheduled ticks open the others, each cascading on from there (with the level
        // random); the one 4 blocks away opens through a neighbour's cascade.
        world.context().random = LegacyRandom::new(3);
        for _ in 0..200 {
            world.step(1);
        }
        for at in near.iter().chain([&outside]) {
            assert_eq!(world.state(*at), s("open_eyeblossom"), "{at:?}");
        }
        assert_eq!(world.state(p(9, 64, 9)), s("potted_closed_eyeblossom"));

        // Neither open nor closed (the attribute's default): nothing changes, nothing drawn.
        let mut world = field(&[first]);
        world.context().environment.eyeblossom_open = None;
        let mut random = SimpleRandom::new(1);
        let untouched = random.clone();
        random_tick_at(&mut world, first, &mut random);
        assert_eq!(world.state(first), s("closed_eyeblossom"));
        assert_eq!(random, untouched);
        assert!(events(&world).is_empty());
    }

    #[test]
    fn eyeblossom_particle_and_sounds() {
        let at = p(4, 64, 4);
        let mut world = field(&[at]);
        let mut random = SimpleRandom::new(1234);
        let mut expected = random.clone();
        random_tick_at(&mut world, at, &mut random);
        let lifetime = 0.5 + expected.next_double();
        let velocity = [
            expected.next_double() - 0.5,
            expected.next_double() + 1.0,
            expected.next_double() - 0.5,
        ];
        let centre = [4.5, 64.5, 4.5];
        let target = [
            centre[0] + velocity[0] * lifetime,
            centre[1] + velocity[1] * lifetime,
            centre[2] + velocity[2] * lifetime,
        ];
        #[allow(clippy::cast_possible_truncation)]
        let duration = (20.0 * lifetime) as i32;
        let open_long = sound_id("minecraft:block.eyeblossom.open_long").unwrap();
        // The particle, then the long sound; the block change goes to clients.
        let recorded: Vec<&WorldEvent> = events(&world)
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    WorldEvent::Particles { .. } | WorldEvent::Sound { .. }
                )
            })
            .collect();
        assert_eq!(
            recorded,
            [
                &WorldEvent::Particles {
                    particle: Particle::Trail {
                        target,
                        color: OPEN_COLOR,
                        duration,
                    },
                    override_limiter: false,
                    always_show: false,
                    pos: centre,
                    dist: [0.0; 3],
                    max_speed: [0.0; 3],
                    count: 1,
                },
                &WorldEvent::Sound {
                    sound: open_long,
                    source: SoundSource::Blocks,
                    pos: centre,
                    volume: 1.0,
                    pitch: 1.0,
                    except: None,
                },
            ]
        );
        assert_eq!(world.changed(), &[at]);

        // Closing by a scheduled tick: the grey trail from the level random and the short
        // sound.
        world.context().environment.eyeblossom_open = Some(false);
        world.context().random = LegacyRandom::new(8);
        let mut level = LegacyRandom::new(8);
        let before = events(&world).len();
        let state = world.state(at);
        world.behaviour().tick(&mut world, state, at);
        assert_eq!(world.state(at), s("closed_eyeblossom"));
        let lifetime = 0.5 + level.next_double();
        for _ in 0..3 {
            level.next_double();
        }
        #[allow(clippy::cast_possible_truncation)]
        let duration = (20.0 * lifetime) as i32;
        let close = sound_id("minecraft:block.eyeblossom.close").unwrap();
        let new = &events(&world)[before..];
        assert!(matches!(
            new.first(),
            Some(WorldEvent::Particles { particle: Particle::Trail { color: CLOSE_COLOR, duration: d, .. }, .. })
                if *d == duration
        ));
        assert!(matches!(new.last(), Some(WorldEvent::Sound { sound, .. }) if *sound == close));
        assert_eq!(world.context_ref().random, level);

        // Potted: the random tick swaps it with the long sound and no cascade; a scheduled
        // tick does nothing.
        let mut world = field(&[p(6, 64, 4)]);
        world.put(at, s("potted_closed_eyeblossom"));
        random_tick_at(&mut world, at, &mut SimpleRandom::new(2));
        assert_eq!(world.state(at), s("potted_open_eyeblossom"));
        assert_eq!(pending(&world, p(6, 64, 4), s("closed_eyeblossom")), None);
        assert!(matches!(
            events(&world).last(),
            Some(WorldEvent::Sound { sound, .. }) if *sound == open_long
        ));
        world.context().environment.eyeblossom_open = Some(false);
        let before = events(&world).len();
        let state = world.state(at);
        world.behaviour().tick(&mut world, state, at);
        assert_eq!(world.state(at), s("potted_open_eyeblossom"));
        assert_eq!(events(&world).len(), before);
    }

    /// An eyeblossom opening or closing posts `BLOCK_CHANGE` with the state it had, on a
    /// random or a scheduled tick; a potted one posts nothing.
    #[test]
    fn eyeblossom_swaps_post_block_change() {
        use crate::world::game_event::{GameEvent, block_center};

        let at = p(4, 64, 4);
        let mut world = field(&[at]);
        world.listen(at, 16);
        random_tick_at(&mut world, at, &mut SimpleRandom::new(3));
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].origin, block_center(at));
        assert_eq!(posts[0].context.source, None);
        assert_eq!(
            posts[0].context.affected_state,
            Some(s("closed_eyeblossom"))
        );

        world.context().environment.eyeblossom_open = Some(false);
        world.behaviour().tick(&mut world, s("open_eyeblossom"), at);
        assert_eq!(world.state(at), s("closed_eyeblossom"));
        let posts = world.take_game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
        assert_eq!(posts[0].context.affected_state, Some(s("open_eyeblossom")));

        world.put(at, s("potted_open_eyeblossom"));
        random_tick_at(&mut world, at, &mut SimpleRandom::new(3));
        assert_eq!(world.state(at), s("potted_closed_eyeblossom"));
        assert!(world.take_game_events().is_empty());
    }
}
