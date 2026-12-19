//! `sculk_patch`: charge cursors of the world-generation `SculkSpreader` walk out from the
//! origin, turning blocks into sculk, laying sculk veins and raising sensors and shriekers.

use serde_json::{Map, Value};

use plank_game::blocks::families::tier2_multiface::can_attach_to;
use plank_game::blocks::support::is_collision_shape_full_block;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::super::level::{FeatureLevel, UPDATE_ALL, offset, step};
use super::super::provider::{property, with_property};
use super::super::{FeatureContext, FeatureError, Placer};
use super::multiface::{DIRECTIONS, Spreader, all_shuffled, has_face, shuffle};
use super::{
    default_state, face_name, face_sturdy, has_fluid, in_tag, int_field, is_air, is_water_source,
    name,
};
use crate::random::Random;

/// `SculkSpreader.createWorldGenSpreader()`.
const REPLACEABLE: &str = "minecraft:sculk_replaceable_world_gen";
const GROWTH_SPAWN_COST: i32 = 50;
const NO_GROWTH_RADIUS: i32 = 1;
const DECAY_FULL_REACH: i32 = 24;
const CHARGE_DECAY_RATE: i32 = 5;
const ADDITIONAL_DECAY_RATE: i32 = 10;
const MAX_CURSORS: usize = 32;

/// A compiled `sculk_patch` feature.
#[derive(Debug)]
pub(super) struct SculkPatch {
    charge_count: i32,
    amount_per_charge: i32,
    spread_attempts: i32,
    growth_rounds: i32,
    spread_rounds: i32,
}

impl SculkPatch {
    pub(super) fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        Ok(Self {
            charge_count: int_field(object, "charge_count")?,
            amount_per_charge: int_field(object, "amount_per_charge")?,
            spread_attempts: int_field(object, "spread_attempts")?,
            growth_rounds: int_field(object, "growth_rounds")?,
            spread_rounds: int_field(object, "spread_rounds")?,
        })
    }
}

/// The blocks with a `SculkBehaviour` (anything else uses the default behaviour).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behaviour {
    Sculk,
    Vein,
    Default,
}

fn behaviour(state: u16) -> Behaviour {
    match name(state) {
        "minecraft:sculk" => Behaviour::Sculk,
        "minecraft:sculk_vein" => Behaviour::Vein,
        _ => Behaviour::Default,
    }
}

/// `MultifaceBlock.availableFaces` (empty for non-multiface blocks), as a bit set in
/// direction order.
fn available_faces(state: u16) -> Vec<Direction> {
    if !matches!(
        name(state),
        "minecraft:sculk_vein" | "minecraft:glow_lichen" | "minecraft:resin_clump"
    ) {
        return Vec::new();
    }
    DIRECTIONS
        .into_iter()
        .filter(|direction| has_face(state, *direction))
        .collect()
}

#[derive(Debug, Clone)]
struct Cursor {
    pos: BlockPos,
    charge: i32,
    update_delay: i32,
    decay_delay: i32,
    facings: Option<Vec<Direction>>,
}

/// `ChargeCursor.NON_CORNER_NEIGHBOURS`: the 18 offsets of the 3×3×3 cube that share a face
/// or an edge, in `betweenClosed` order (x fastest, then y, then z).
fn non_corner_neighbours() -> Vec<(i32, i32, i32)> {
    let mut list = Vec::with_capacity(18);
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                if (x == 0 || y == 0 || z == 0) && (x, y, z) != (0, 0, 0) {
                    list.push((x, y, z));
                }
            }
        }
    }
    list
}

fn set_and_update(level: &mut FeatureLevel<'_>, pos: BlockPos, state: u16) {
    level.set_block(pos, state, UPDATE_ALL);
}

/// `SculkVeinBlock.regrow`.
fn regrow(level: &mut FeatureLevel<'_>, pos: BlockPos, existing: u16, faces: &[Direction]) -> bool {
    let mut state = default_state("minecraft:sculk_vein");
    let mut any = false;
    for &face in faces {
        if can_attach_to(level.block(step(pos, face)), face) {
            state = with_property(state, face_name(face), "true");
            any = true;
        }
    }
    if !any {
        return false;
    }
    if has_fluid(existing) {
        state = with_property(state, "waterlogged", "true");
    }
    set_and_update(level, pos, state);
    true
}

/// `attemptSpreadVein` of each behaviour.
fn attempt_spread_vein(
    level: &mut FeatureLevel<'_>,
    kind: Behaviour,
    pos: BlockPos,
    state: u16,
    facings: Option<&[Direction]>,
) -> bool {
    let vein = Spreader::of(default_state("minecraft:sculk_vein"));
    match kind {
        Behaviour::Sculk | Behaviour::Vein => vein.spread_all(level, state, pos, true) > 0,
        Behaviour::Default => match facings {
            None => {
                let current = level.block(pos);
                Spreader::sculk_same_space().spread_all(level, current, pos, true) > 0
            }
            Some(faces) if !faces.is_empty() => {
                if !is_air(state) && !is_water_source(state) {
                    false
                } else {
                    regrow(level, pos, state, faces)
                }
            }
            Some(_) => vein.spread_all(level, state, pos, true) > 0,
        },
    }
}

/// `SculkVeinBlock.onDischarged` (the other behaviours do nothing).
fn on_discharged(level: &mut FeatureLevel<'_>, kind: Behaviour, mut state: u16, pos: BlockPos) {
    if kind != Behaviour::Vein || name(state) != "minecraft:sculk_vein" {
        return;
    }
    for direction in DIRECTIONS {
        if has_face(state, direction)
            && name(level.block(step(pos, direction))) == "minecraft:sculk"
        {
            state = with_property(state, face_name(direction), "false");
        }
    }
    if !DIRECTIONS
        .iter()
        .any(|direction| has_face(state, *direction))
    {
        state = if has_fluid(level.block(pos)) {
            default_state("minecraft:water")
        } else {
            default_state("minecraft:air")
        };
    }
    set_and_update(level, pos, state);
}

/// `SculkVeinBlock.attemptPlaceSculk`.
fn attempt_place_sculk(level: &mut FeatureLevel<'_>, pos: BlockPos, random: &mut Random) -> bool {
    let state = level.block(pos);
    for support in all_shuffled(random) {
        if !has_face(state, support) {
            continue;
        }
        let support_pos = step(pos, support);
        if !in_tag(level.block(support_pos), REPLACEABLE) {
            continue;
        }
        let sculk = default_state("minecraft:sculk");
        set_and_update(level, support_pos, sculk);
        Spreader::of(default_state("minecraft:sculk_vein")).spread_all(
            level,
            sculk,
            support_pos,
            true,
        );
        let skip = support.opposite();
        for direction in DIRECTIONS {
            if direction == skip {
                continue;
            }
            let vein_pos = step(support_pos, direction);
            let vein = level.block(vein_pos);
            if name(vein) == "minecraft:sculk_vein" {
                on_discharged(level, Behaviour::Vein, vein, vein_pos);
            }
        }
        return true;
    }
    false
}

/// `SculkBlock.canPlaceGrowth`.
fn can_place_growth(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    let above = level.block(offset(pos, 0, 1, 0));
    if !(is_air(above) || (name(above) == "minecraft:water" && is_water_source(above))) {
        return false;
    }
    let mut count = 0;
    for x in -4..=4 {
        for y in 0..=2 {
            for z in -4..=4 {
                if in_tag(
                    level.block(offset(pos, x, y, z)),
                    "minecraft:sculk_growth_inhibitors",
                ) {
                    count += 1;
                }
            }
        }
    }
    count <= 2
}

/// `SculkBlock.getDecayPenalty`: the charge a cursor loses for sitting away from the patch
/// origin. Inside the quiet radius there is no loss beyond the floor of one; the loss share
/// grows with the squared distance past that radius, reaches the whole half charge at the
/// full reach, and stays capped there.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn decay_penalty(cursor_pos: BlockPos, patch_origin: BlockPos, stored_charge: i32) -> i32 {
    let axis_gaps = [
        (cursor_pos.x, patch_origin.x),
        (cursor_pos.y, patch_origin.y),
        (cursor_pos.z, patch_origin.z),
    ];
    let mut squared_gap = 0.0_f64;
    for (here, there) in axis_gaps {
        let along = f64::from(here - there);
        squared_gap += along * along;
    }
    let gap = squared_gap.sqrt() as f32;
    let beyond_quiet_zone = gap - NO_GROWTH_RADIUS as f32;
    let beyond_square = beyond_quiet_zone * beyond_quiet_zone;
    let full_reach_square =
        (DECAY_FULL_REACH - NO_GROWTH_RADIUS) * (DECAY_FULL_REACH - NO_GROWTH_RADIUS);
    let falloff_share = (beyond_square / full_reach_square as f32).min(1.0);
    1.max((stored_charge as f32 * falloff_share * 0.5) as i32)
}

/// `attemptUseCharge` of each behaviour.
fn attempt_use_charge(
    level: &mut FeatureLevel<'_>,
    kind: Behaviour,
    cursor: &Cursor,
    origin: BlockPos,
    random: &mut Random,
    spread_veins: bool,
) -> i32 {
    match kind {
        Behaviour::Default => {
            if cursor.decay_delay > 0 {
                cursor.charge
            } else {
                0
            }
        }
        Behaviour::Vein => {
            if spread_veins && attempt_place_sculk(level, cursor.pos, random) {
                cursor.charge - 1
            } else if random.next_int_bounded(CHARGE_DECAY_RATE) == 0 {
                #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
                let half = (cursor.charge as f32 * 0.5).floor() as i32;
                half
            } else {
                cursor.charge
            }
        }
        Behaviour::Sculk => {
            let charge = cursor.charge;
            if charge == 0 || random.next_int_bounded(CHARGE_DECAY_RATE) != 0 {
                return charge;
            }
            let pos = cursor.pos;
            let close = pos == origin;
            if !close && can_place_growth(level, pos) {
                if random.next_int_bounded(GROWTH_SPAWN_COST) < charge {
                    let growth_pos = offset(pos, 0, 1, 0);
                    let mut growth = if random.next_int_bounded(11) == 0 {
                        with_property(
                            default_state("minecraft:sculk_shrieker"),
                            "can_summon",
                            "true",
                        )
                    } else {
                        default_state("minecraft:sculk_sensor")
                    };
                    if property(growth, "waterlogged").is_some()
                        && has_fluid(level.block(growth_pos))
                    {
                        growth = with_property(growth, "waterlogged", "true");
                    }
                    set_and_update(level, growth_pos, growth);
                }
                0.max(charge - GROWTH_SPAWN_COST)
            } else if random.next_int_bounded(ADDITIONAL_DECAY_RATE) != 0 {
                charge
            } else {
                charge
                    - if close {
                        1
                    } else {
                        decay_penalty(pos, origin, charge)
                    }
            }
        }
    }
}

/// `isUnobstructed`.
fn unobstructed(level: &FeatureLevel<'_>, from: BlockPos, direction: Direction) -> bool {
    !face_sturdy(level.block(step(from, direction)), direction.opposite())
}

/// `isMovementUnobstructed`.
fn movement_unobstructed(level: &FeatureLevel<'_>, from: BlockPos, to: BlockPos) -> bool {
    let (dx, dy, dz) = (to.x - from.x, to.y - from.y, to.z - from.z);
    if dx.abs() + dy.abs() + dz.abs() == 1 {
        return true;
    }
    let x = if dx < 0 {
        Direction::West
    } else {
        Direction::East
    };
    let y = if dy < 0 {
        Direction::Down
    } else {
        Direction::Up
    };
    let z = if dz < 0 {
        Direction::North
    } else {
        Direction::South
    };
    if dx == 0 {
        unobstructed(level, from, y) || unobstructed(level, from, z)
    } else if dy == 0 {
        unobstructed(level, from, x) || unobstructed(level, from, z)
    } else {
        unobstructed(level, from, x) || unobstructed(level, from, y)
    }
}

/// `SculkVeinBlock.hasSubstrateAccess`.
fn has_substrate_access(level: &FeatureLevel<'_>, state: u16, pos: BlockPos) -> bool {
    name(state) == "minecraft:sculk_vein"
        && DIRECTIONS.iter().any(|direction| {
            has_face(state, *direction)
                && in_tag(
                    level.block(step(pos, *direction)),
                    "minecraft:sculk_replaceable",
                )
        })
}

/// `getValidMovementPos`.
fn valid_movement_pos(
    level: &FeatureLevel<'_>,
    pos: BlockPos,
    random: &mut Random,
    origin: BlockPos,
    neighbours: &[(i32, i32, i32)],
) -> Option<BlockPos> {
    let mut offsets = neighbours.to_vec();
    shuffle(&mut offsets, random);
    let mut target = pos;
    for (x, y, z) in offsets {
        let neighbour = offset(pos, x, y, z);
        let (ox, oz) = (origin.x - neighbour.x, origin.z - neighbour.z);
        if ox * ox + oz * oz > 144 {
            continue;
        }
        let state = level.block(neighbour);
        if behaviour(state) != Behaviour::Default && movement_unobstructed(level, pos, neighbour) {
            target = neighbour;
            if has_substrate_access(level, state, neighbour) {
                break;
            }
        }
    }
    (target != pos).then_some(target)
}

/// `ChargeCursor.update` for a world-generation spreader.
fn update_cursor(
    level: &mut FeatureLevel<'_>,
    cursor: &mut Cursor,
    origin: BlockPos,
    random: &mut Random,
    spread_veins: bool,
    neighbours: &[(i32, i32, i32)],
) {
    if cursor.charge <= 0 {
        return;
    }
    if cursor.update_delay > 0 {
        cursor.update_delay -= 1;
        return;
    }
    let mut state = level.block(cursor.pos);
    let mut kind = behaviour(state);
    if spread_veins
        && attempt_spread_vein(level, kind, cursor.pos, state, cursor.facings.as_deref())
        && kind != Behaviour::Sculk
    {
        state = level.block(cursor.pos);
        kind = behaviour(state);
    }
    cursor.charge = attempt_use_charge(level, kind, cursor, origin, random, spread_veins);
    if cursor.charge <= 0 {
        on_discharged(level, kind, state, cursor.pos);
        return;
    }
    if let Some(target) = valid_movement_pos(level, cursor.pos, random, origin, neighbours) {
        on_discharged(level, kind, state, cursor.pos);
        cursor.pos = target;
        state = level.block(target);
    } else {
        on_discharged(level, kind, state, cursor.pos);
        cursor.charge = 0;
        return;
    }
    if behaviour(state) != Behaviour::Default {
        cursor.facings = Some(available_faces(state));
    }
    cursor.decay_delay = if kind == Behaviour::Default {
        (cursor.decay_delay - 1).max(0)
    } else {
        1
    };
    cursor.update_delay = 1;
}

impl SculkPatch {
    /// `canSpreadFrom`: a patch may start at its origin when the origin block itself is
    /// sculk or a vein, or is air or source water backed by a solid neighbour. Any other
    /// origin block, and flowing water, refuse the patch before any neighbour is read.
    fn can_spread_from(level: &FeatureLevel<'_>, patch_origin: BlockPos) -> bool {
        let origin_state = level.block(patch_origin);
        match behaviour(origin_state) {
            Behaviour::Sculk | Behaviour::Vein => return true,
            Behaviour::Default => {}
        }
        let startable_ground = is_air(origin_state)
            || (name(origin_state) == "minecraft:water" && is_water_source(origin_state));
        if !startable_ground {
            return false;
        }
        for side in DIRECTIONS {
            if is_collision_shape_full_block(level.block(step(patch_origin, side))) {
                return true;
            }
        }
        false
    }
}

impl Placer for SculkPatch {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        if !Self::can_spread_from(level, origin) {
            return false;
        }
        let neighbours = non_corner_neighbours();
        let rounds = self.spread_rounds + self.growth_rounds;
        for round in 0..rounds {
            let mut cursors: Vec<Cursor> = Vec::new();
            for _ in 0..self.charge_count {
                let mut charge = self.amount_per_charge;
                while charge > 0 {
                    let current = charge.min(1000);
                    if cursors.len() < MAX_CURSORS {
                        cursors.push(Cursor {
                            pos: origin,
                            charge: current,
                            update_delay: 0,
                            decay_delay: 1,
                            facings: None,
                        });
                    }
                    charge -= current;
                }
            }
            let spread_veins = round < self.spread_rounds;
            for _ in 0..self.spread_attempts {
                if cursors.is_empty() {
                    continue;
                }
                let mut kept = Vec::with_capacity(cursors.len());
                for mut cursor in cursors {
                    let dist = (cursor.pos.x - origin.x)
                        .abs()
                        .max((cursor.pos.y - origin.y).abs())
                        .max((cursor.pos.z - origin.z).abs());
                    if dist > 1024 {
                        continue;
                    }
                    update_cursor(
                        level,
                        &mut cursor,
                        origin,
                        random,
                        spread_veins,
                        &neighbours,
                    );
                    if cursor.charge > 0 {
                        kept.push(cursor);
                    }
                }
                cursors = kept;
            }
        }
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use plank_data::{GameVersion, game_data};
    use plank_types::ChunkPos;
    use plank_world::Chunk;
    use rustc_hash::FxHashMap;

    use super::super::super::level::ProtoChunk;
    use super::*;

    /// Sculk grows, and a vein takes a place, under or in a water source but not flowing water.
    #[test]
    fn sculk_grows_into_source_water_only() {
        plank_mojang::testing::install_templates().expect("official server jar");
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                let dimension =
                    plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
                let chunk = ChunkPos::new(0, 0);
                let mut chunks = FxHashMap::default();
                chunks.insert(chunk, ProtoChunk::new(Chunk::empty(chunk, dimension, 0)));
                let fallback = |_: i32, _: i32, _: i32| 0;
                let mut level = FeatureLevel::new(&mut chunks, chunk, 1, 63, &fallback);
                let (floor, pos) = (BlockPos::new(8, 0, 8), BlockPos::new(8, 1, 8));
                level.set_block(floor, default_state("minecraft:stone"), UPDATE_ALL);
                for (amount, source) in [("0", true), ("1", false), ("8", false)] {
                    let water = with_property(default_state("minecraft:water"), "level", amount);
                    level.set_block(pos, water, UPDATE_ALL);
                    assert_eq!(
                        can_place_growth(&level, floor),
                        source,
                        "{version}: growth under water level {amount}"
                    );
                    let grown = attempt_spread_vein(
                        &mut level,
                        Behaviour::Default,
                        pos,
                        water,
                        Some(&[Direction::Down]),
                    );
                    assert_eq!(grown, source, "{version}: vein in water level {amount}");
                }
            });
        }
    }

    /// The decay charge: nothing inside the quiet radius, a growing share up to the full
    /// reach, capped there, always at least one. Distances along one axis are exact, so the
    /// expected charges follow from the squared excess over the squared reach.
    #[test]
    fn decay_penalty_follows_the_squared_excess_share() {
        let origin = BlockPos::new(0, 0, 0);
        let at = |x: i32, y: i32, z: i32, charge: i32| {
            decay_penalty(BlockPos::new(x, y, z), origin, charge)
        };
        // No excess: the share is zero and the floor of one applies.
        assert_eq!(at(0, 0, 0, 1000), 1);
        assert_eq!(at(1, 0, 0, 1000), 1);
        assert_eq!(at(24, 0, 0, -10), 1);
        // Part way out: (12-1)^2 / (24-1)^2 of half the charge, truncated.
        assert_eq!(at(12, 0, 0, 100), 11);
        assert_eq!(at(0, 3, 4, 1000), 15);
        // At the full reach the share is one; past it the cap keeps it there.
        assert_eq!(at(24, 0, 0, 10), 5);
        assert_eq!(at(24, 0, 0, 11), 5);
        assert_eq!(at(25, 0, 0, 100), 50);
        assert_eq!(at(0, 0, -40, 100), 50);
    }

    /// Where sculk may start: a sculk block itself spreads anywhere, air and source water
    /// only next to a full-collision block, flowing water and other blocks never.
    #[test]
    fn spread_starts_from_sculk_air_and_source_water_only() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let chunk = ChunkPos::new(0, 0);
        let mut chunks = FxHashMap::default();
        chunks.insert(chunk, ProtoChunk::new(Chunk::empty(chunk, dimension, 0)));
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, chunk, 1, 63, &fallback);
        let floor = BlockPos::new(8, 0, 8);
        let pos = BlockPos::new(8, 1, 8);
        let stone = default_state("minecraft:stone");
        let air = default_state("minecraft:air");
        let set = |level: &mut FeatureLevel<'_>, at: BlockPos, state: u16| {
            level.set_block(at, state, UPDATE_ALL);
        };
        // A sculk block is accepted on its own, with no solid neighbour at all.
        set(&mut level, floor, air);
        set(&mut level, pos, default_state("minecraft:sculk"));
        assert!(SculkPatch::can_spread_from(&level, pos), "sculk origin");
        // Air needs a full-collision neighbour.
        set(&mut level, pos, air);
        assert!(
            !SculkPatch::can_spread_from(&level, pos),
            "air without support"
        );
        set(&mut level, floor, stone);
        assert!(SculkPatch::can_spread_from(&level, pos), "air on stone");
        // Source water behaves like air; flowing water does not.
        let source = with_property(default_state("minecraft:water"), "level", "0");
        set(&mut level, pos, source);
        assert!(
            SculkPatch::can_spread_from(&level, pos),
            "source water on stone"
        );
        for amount in ["1", "8"] {
            let flowing = with_property(default_state("minecraft:water"), "level", amount);
            set(&mut level, pos, flowing);
            assert!(
                !SculkPatch::can_spread_from(&level, pos),
                "flowing water level {amount}"
            );
        }
        // Any other block is refused outright.
        set(&mut level, pos, stone);
        assert!(!SculkPatch::can_spread_from(&level, pos), "stone origin");
    }
}
