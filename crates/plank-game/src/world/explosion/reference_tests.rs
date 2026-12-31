//! The ray walk and the exposure against plain forms of both, kept here: one `world.state`
//! per read, `f64::floor`, a hash set of judged positions, every exposure ray cast. Thousands
//! of explosions on random worlds, both versions: the same list in the same order, the same
//! random state afterwards and the same exposure bit for bit. Damage, knockback, drops, fire
//! and block entities follow from those two answers.

use plank_data::GameVersion;
use plank_data::blocks::{STATE_COUNT, block};
use plank_data::game_data::with_version;
use rustc_hash::FxHashSet;

use super::*;
use crate::loot::random::LegacyRandom;
use crate::world::memory::MemoryWorld;

fn old_floor(value: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation, reason = "Java's Mth.floor")]
    let floored = value.floor() as i32;
    floored
}

fn old_positions(world: &mut dyn BlockWorld, params: &ExplosionParams) -> Vec<BlockPos> {
    let mut judged: FxHashSet<BlockPos> = FxHashSet::default();
    let mut list = Vec::new();
    let center = params.center;
    for j in 0..16_u8 {
        for k in 0..16_u8 {
            for l in 0..16_u8 {
                if !(j == 0 || j == 15 || k == 0 || k == 15 || l == 0 || l == 15) {
                    continue;
                }
                let mut dx = f64::from(f32::from(j) / 15.0 * 2.0 - 1.0);
                let mut dy = f64::from(f32::from(k) / 15.0 * 2.0 - 1.0);
                let mut dz = f64::from(f32::from(l) / 15.0 * 2.0 - 1.0);
                let length = (dx * dx + dy * dy + dz * dz).sqrt();
                dx /= length;
                dy /= length;
                dz /= length;
                let draw = world.context().random.next_float();
                let mut power = params.radius * (0.7 + draw * 0.6);
                let (mut x, mut y, mut z) = (center.x, center.y, center.z);
                let step = f64::from(0.3_f32);
                while power > 0.0 {
                    let pos = BlockPos::new(old_floor(x), old_floor(y), old_floor(z));
                    if !world.in_world_bounds(pos) {
                        break;
                    }
                    let state = world.state(pos);
                    let spared =
                        params.damage.spares_rails && rail_at_or_above(world.as_dyn(), pos, state);
                    if let Some(resistance) = params.damage.resistance_at(pos, state) {
                        let resistance = if spared { 0.0 } else { resistance };
                        power -= (resistance + 0.3) * 0.3;
                    }
                    if power > 0.0
                        && !spared
                        && params.damage.should_block_explode(state)
                        && judged.insert(pos)
                        && is_destroyable_in(world.as_dyn(), state)
                        && (params.fire || !plank_data::blocks::is_air(state))
                    {
                        list.push(pos);
                        headless_piston_base(world, state, pos, &mut list);
                    }
                    x += dx * step;
                    y += dy * step;
                    z += dz * step;
                    power -= 0.225_000_01;
                }
            }
        }
    }
    list
}

fn old_seen(world: &dyn BlockWorld, center: Vec3, aabb: &Aabb, context: &CollisionContext) -> f32 {
    let sx = 1.0 / ((aabb[3] - aabb[0]) * 2.0 + 1.0);
    let sy = 1.0 / ((aabb[4] - aabb[1]) * 2.0 + 1.0);
    let sz = 1.0 / ((aabb[5] - aabb[2]) * 2.0 + 1.0);
    let gx = (1.0 - (1.0 / sx).floor() * sx) / 2.0;
    let gz = (1.0 - (1.0 / sz).floor() * sz) / 2.0;
    if sx < 0.0 || sy < 0.0 || sz < 0.0 {
        return 0.0;
    }
    let (diff_x, diff_y, diff_z) = (aabb[3] - aabb[0], aabb[4] - aabb[1], aabb[5] - aabb[2]);
    let (off_x, off_z) = (gx + aabb[0], gz + aabb[2]);
    let mut seen = 0_u16;
    let mut total = 0_u16;
    let mut fx: f64 = 0.0;
    while fx <= 1.0 {
        let from_x = fx.mul_add(diff_x, off_x);
        let mut fy: f64 = 0.0;
        while fy <= 1.0 {
            let from_y = fy.mul_add(diff_y, aabb[1]);
            let mut fz: f64 = 0.0;
            while fz <= 1.0 {
                let from = Vec3::new(from_x, from_y, fz.mul_add(diff_z, off_z));
                if !old_hit(world, from, center, context) {
                    seen = seen.saturating_add(1);
                }
                total = total.saturating_add(1);
                fz += sz;
            }
            fy += sy;
        }
        fx += sx;
    }
    if total == 0 {
        return 0.0;
    }
    f32::from(seen) / f32::from(total)
}

fn old_hit(world: &dyn BlockWorld, from: Vec3, to: Vec3, context: &CollisionContext) -> bool {
    const EPSILON: f64 = 1.0e-7;
    let adjust = [
        EPSILON * (from.x - to.x),
        EPSILON * (from.y - to.y),
        EPSILON * (from.z - to.z),
    ];
    if adjust.iter().all(|&a| a == 0.0) {
        return false;
    }
    let start = [from.x + adjust[0], from.y + adjust[1], from.z + adjust[2]];
    let end = [to.x - adjust[0], to.y - adjust[1], to.z - adjust[2]];
    let mut cell = start.map(old_floor);
    let mut step = [0; 3];
    let mut delta = [f64::MAX; 3];
    let mut next = [0.0; 3];
    for axis in 0..3 {
        let diff = end[axis] - start[axis];
        step[axis] = if diff > 0.0 {
            1
        } else if diff < 0.0 {
            -1
        } else {
            0
        };
        if step[axis] != 0 {
            delta[axis] = f64::from(step[axis]) / diff;
        }
        let frac = start[axis] - start[axis].floor();
        next[axis] = delta[axis] * if diff > 0.0 { 1.0 - frac } else { frac };
    }
    loop {
        let pos = BlockPos::new(cell[0], cell[1], cell[2]);
        if old_cell_hit(world, pos, from, to, context) {
            return true;
        }
        if next[0] > 1.0 && next[1] > 1.0 && next[2] > 1.0 {
            return false;
        }
        let axis = if next[0] < next[1] {
            if next[0] < next[2] { 0 } else { 2 }
        } else if next[1] < next[2] {
            1
        } else {
            2
        };
        cell[axis] += step[axis];
        next[axis] += delta[axis];
    }
}

fn old_cell_hit(
    world: &dyn BlockWorld,
    pos: BlockPos,
    from: Vec3,
    to: Vec3,
    context: &CollisionContext,
) -> bool {
    let state = world.state(pos);
    if plank_data::blocks::is_air(state) {
        return false;
    }
    let shapes = world
        .behaviour()
        .collision_shape_for(world, state, pos, context);
    if shapes.is_empty() {
        return false;
    }
    let diff = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z);
    if diff.x * diff.x + diff.y * diff.y + diff.z * diff.z < 1.0e-7 {
        return false;
    }
    let (px, py, pz) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let test = Vec3::new(
        from.x + diff.x * 0.001,
        from.y + diff.y * 0.001,
        from.z + diff.z * 0.001,
    );
    shapes.iter().any(|b| {
        let moved = [
            b[0] + px,
            b[1] + py,
            b[2] + pz,
            b[3] + px,
            b[4] + py,
            b[5] + pz,
        ];
        let inside = (moved[0]..moved[3]).contains(&test.x)
            && (moved[1]..moved[4]).contains(&test.y)
            && (moved[2]..moved[5]).contains(&test.z);
        inside || inside::clip(&moved, from, to).is_some()
    })
}

// =============================================================================================
// Random worlds
// =============================================================================================

/// The blocks a world is built from, besides the odd state of any block: every state of each
/// (waterlogged ones included).
const BLOCKS: &[&str] = &[
    "stone",
    "dirt",
    "obsidian",
    "bedrock",
    "glass",
    "tnt",
    "water",
    "lava",
    "oak_stairs",
    "oak_slab",
    "oak_fence",
    "snow",
    "cobweb",
    "fire",
    "scaffolding",
    "powder_snow",
    "bamboo",
    "pointed_dripstone",
    "moving_piston",
    "nether_portal",
    "rail",
    "barrier",
    "short_grass",
    "chest",
    "cave_air",
];

struct Rng(LegacyRandom);

impl Rng {
    fn below(&mut self, bound: usize) -> usize {
        let bound = i32::try_from(bound).unwrap();
        usize::try_from(self.0.next_int_bounded(bound)).unwrap()
    }

    fn unit(&mut self) -> f64 {
        f64::from(self.0.next_float())
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + self.unit() * (high - low)
    }

    fn state(&mut self) -> u16 {
        if self.below(20) == 0 {
            return u16::try_from(self.below(usize::try_from(STATE_COUNT).unwrap())).unwrap();
        }
        let name = BLOCKS[self.below(BLOCKS.len())];
        let Some(block) = block(&format!("minecraft:{name}")) else {
            return 0;
        };
        let states: usize = block
            .properties
            .iter()
            .map(|p| p.values.len())
            .product::<usize>()
            .max(1);
        block.first_state + u16::try_from(self.below(states)).unwrap()
    }
}

/// A world of random blocks around `base`, with `solid` of its cells filled, and at times
/// one of its chunks unloaded.
fn random_world(rng: &mut Rng, base: BlockPos, solid: f64) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    // A few states only, so that neighbouring cells repeat.
    let states: Vec<u16> = (0..6).map(|_| rng.state()).collect();
    for x in -11..=11 {
        for y in -9..=9 {
            for z in -11..=11 {
                if rng.unit() >= solid {
                    continue;
                }
                let state = if rng.below(8) == 0 {
                    rng.state()
                } else {
                    states[rng.below(states.len())]
                };
                world.put(BlockPos::new(base.x + x, base.y + y, base.z + z), state);
            }
        }
    }
    if rng.below(4) == 0 {
        world.unload(BlockPos::new(base.x + 9, base.y, base.z + 9).chunk());
    }
    world
}

fn point(rng: &mut Rng, base: BlockPos, reach: f64) -> Vec3 {
    let mut axis = |of: i32| {
        let value = f64::from(of) + rng.between(-reach, reach);
        // Whole numbers and halves: rays that graze faces and corners.
        match rng.below(6) {
            0 => value.floor(),
            1 => value.floor() + 0.5,
            _ => value,
        }
    };
    Vec3::new(axis(base.x), axis(base.y), axis(base.z))
}

fn calculator(rng: &mut Rng, center: Vec3) -> ExplosionDamage {
    match rng.below(9) {
        0 => ExplosionDamage::WIND_CHARGE,
        1 => ExplosionDamage::WIND,
        2 => ExplosionDamage::wind_burst(2),
        3 => ExplosionDamage::USED_PORTAL,
        4 => ExplosionDamage::PRIMED_TNT_CART,
        5 => ExplosionDamage {
            resistance_override: Some((
                BlockPos::new(
                    old_floor(center.x),
                    old_floor(center.y),
                    old_floor(center.z),
                ),
                100.0,
            )),
            ..ExplosionDamage::DEFAULT
        },
        _ => ExplosionDamage::DEFAULT,
    }
}

fn params(rng: &mut Rng, center: Vec3, round: usize) -> ExplosionParams {
    // The creeper, TNT, bed, crystal, wind and skull radii, and now and then a large one.
    let radius = if round % 40 == 39 {
        [20.0, 40.0][rng.below(2)]
    } else {
        [0.1, 1.0, 1.2, 3.0, 4.0, 4.0, 4.0, 5.0, 6.0, 7.0][rng.below(10)]
    };
    ExplosionParams {
        center,
        radius,
        fire: rng.below(3) == 0,
        interaction: BlockInteraction::Destroy,
        source: None,
        indirect_source: None,
        damage_source: None,
        damage: calculator(rng, center),
        particles: ExplosionVisuals::DEFAULT,
        sets_impulse: false,
    }
}

fn victim_box(rng: &mut Rng, base: BlockPos) -> Aabb {
    let feet = point(rng, base, 8.0);
    let (width, height) = [
        (0.98, 0.98),
        (0.25, 0.25),
        (0.6, 1.8),
        (0.6, 1.95),
        (1.4, 0.9),
        (4.0, 4.0),
        (0.0, 0.0),
    ][rng.below(7)];
    [
        feet.x - width / 2.0,
        feet.y,
        feet.z - width / 2.0,
        feet.x + width / 2.0,
        feet.y + height,
        feet.z + width / 2.0,
    ]
}

fn bases() -> [BlockPos; 4] {
    [
        BlockPos::new(8, 64, 8),
        BlockPos::new(-3, -60, 17),
        BlockPos::new(1, 316, -1),
        BlockPos::new(29_999_995, 70, -29_999_995),
    ]
}

fn compare(version: GameVersion) {
    let mut rng = Rng(LegacyRandom::new(0x7A7));
    let (mut listed, mut clear, mut shadowed) = (0_usize, 0_usize, 0_usize);
    for world_index in 0..24 {
        let base = bases()[world_index % 4];
        let solid = [0.0, 0.03, 0.3, 0.7, 0.97, 1.0][world_index / 4];
        let mut world = random_world(&mut rng, base, solid);
        for round in 0..60 {
            let center = point(&mut rng, base, 6.0);
            let params = params(&mut rng, center, round);
            // Paper's two settings that change the list, in every combination.
            let settings = &mut world.context().environment.unsupported;
            settings.allow_permanent_block_break_exploits = round % 2 == 1;
            settings.allow_headless_pistons = round % 4 >= 2;
            let seed = i64::from(rng.0.next_int());
            world.context().random = LegacyRandom::new(seed);
            let expected = old_positions(&mut world, &params);
            let after = world.context().random.state();
            world.context().random = LegacyRandom::new(seed);
            let list = calculate_positions(&mut world, &params);
            let at = format!("{version:?} world {world_index} round {round}: {params:?}");
            assert_eq!(list, expected, "{at}");
            assert_eq!(world.context().random.state(), after, "{at}");
            listed += list.len();
            for _ in 0..6 {
                let aabb = victim_box(&mut rng, base);
                let context = CollisionContext {
                    entity: (rng.below(2) == 0).then_some(EntityRef::Stored(1)),
                    entity_bottom: aabb[1],
                    descending: rng.below(4) == 0,
                    ..CollisionContext::empty()
                };
                let expected = old_seen(&world, center, &aabb, &context);
                let seen = seen_percent(&world, center, &aabb, &context);
                assert_eq!(seen.to_bits(), expected.to_bits(), "{at}: {aabb:?}");
                if seen.to_bits() == 1.0_f32.to_bits() {
                    clear += 1;
                } else {
                    shadowed += 1;
                }
            }
        }
    }
    // The worlds exercise both answers.
    assert!(
        listed > 10_000 && clear > 1_000 && shadowed > 1_000,
        "{listed} {clear} {shadowed}"
    );
}

#[test]
fn rays_and_exposure_match_the_plain_forms_26_3() {
    with_version(GameVersion::V26_3, || compare(GameVersion::V26_3));
}

#[test]
fn rays_and_exposure_match_the_plain_forms_26_4() {
    with_version(GameVersion::V26_4, || compare(GameVersion::V26_4));
}

/// A lone block in open air, moved around the box of the rays: the shortcut for a clear box
/// must see every cell the walk can.
#[test]
fn a_block_anywhere_near_the_rays_is_seen_as_before() {
    let mut rng = Rng(LegacyRandom::new(41));
    let base = BlockPos::new(8, 64, 8);
    let stone = plank_data::default_state!("minecraft:stone").unwrap();
    let mut shadowed = 0_usize;
    for _ in 0..1_500 {
        let mut world = MemoryWorld::new();
        let center = point(&mut rng, base, 4.0);
        let aabb = victim_box(&mut rng, base);
        let mut near = |low: f64, high: f64, to: f64| {
            let (min, max) = (low.min(to), high.max(to));
            let cells = usize::try_from(old_floor(max) - old_floor(min) + 3).unwrap();
            old_floor(min) - 1 + i32::try_from(rng.below(cells)).unwrap()
        };
        let pos = BlockPos::new(
            near(aabb[0], aabb[3], center.x),
            near(aabb[1], aabb[4], center.y),
            near(aabb[2], aabb[5], center.z),
        );
        world.put(pos, stone);
        let context = CollisionContext::empty();
        let expected = old_seen(&world, center, &aabb, &context);
        let seen = seen_percent(&world, center, &aabb, &context);
        assert_eq!(
            seen.to_bits(),
            expected.to_bits(),
            "{center:?} {aabb:?} {pos:?}"
        );
        shadowed += usize::from(seen.to_bits() != 1.0_f32.to_bits());
    }
    assert!(shadowed > 100, "{shadowed}");
}

#[test]
fn reader_matches_the_world() {
    let mut rng = Rng(LegacyRandom::new(99));
    for (index, base) in bases().into_iter().enumerate() {
        let world = random_world(&mut rng, base, 0.6);
        let mut reader = Reader::default();
        let mut pos = base;
        for step in 0..20_000 {
            pos = if step % 97 == 0 {
                let far = [1, 40, 400][rng.below(3)];
                let mut jump = |of: i32| of + i32::try_from(rng.below(2 * far)).unwrap();
                BlockPos::new(jump(base.x - 20), jump(base.y - 20), jump(base.z - 20))
            } else {
                let mut walk = |of: i32| of + i32::try_from(rng.below(3)).unwrap() - 1;
                BlockPos::new(walk(pos.x), walk(pos.y), walk(pos.z))
            };
            if step % 2 == 0 {
                assert_eq!(
                    reader.state(&world, pos),
                    world.state(pos),
                    "{index} {pos:?}"
                );
            } else {
                let expected = world.in_world_bounds(pos).then(|| world.state(pos));
                assert_eq!(
                    reader.state_in_bounds(&world, pos),
                    expected,
                    "{index} {pos:?}"
                );
            }
        }
    }
}
