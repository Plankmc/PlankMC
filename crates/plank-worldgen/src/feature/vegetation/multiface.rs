//! Face-attached growths: `multiface_growth` (glow lichen, sculk veins, with
//! `MultifaceSpreader`) and `vines`.

use serde_json::{Map, Value};

use plank_game::blocks::families::tier2_multiface::can_attach_to;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::super::blockset::{BlockSet, block_index, block_named};
use super::super::level::{FeatureLevel, UPDATE_ALL, UPDATE_CLIENTS, step};
use super::super::predicate::is_replaceable;
use super::super::provider::{property, with_property};
use super::super::{FeatureContext, FeatureError, Placer, invalid};
use super::{
    HORIZONTAL, block_set, bool_or, default_state, face_name, face_sturdy, field, float_or,
    has_fluid, in_tag, int_or, is_air, is_water_source, name,
};
use crate::random::Random;

/// Vanilla's `Direction.values()` order.
pub(super) const DIRECTIONS: [Direction; 6] = [
    Direction::Down,
    Direction::Up,
    Direction::North,
    Direction::South,
    Direction::West,
    Direction::East,
];

/// `Util.shuffle`: Fisher-Yates from the end, one `nextInt(i)` per slot.
pub(super) fn shuffle<T>(list: &mut [T], random: &mut Random) {
    for i in (2..=list.len()).rev() {
        let j = random.next_int_bounded(i32::try_from(i).unwrap_or(i32::MAX));
        list.swap(i - 1, usize::try_from(j).unwrap_or(0));
    }
}

/// `Direction.allShuffled(random)`.
pub(super) fn all_shuffled(random: &mut Random) -> [Direction; 6] {
    let mut directions = DIRECTIONS;
    shuffle(&mut directions, random);
    directions
}

const fn axis(direction: Direction) -> u8 {
    match direction {
        Direction::Down | Direction::Up => 1,
        Direction::North | Direction::South => 2,
        Direction::West | Direction::East => 0,
    }
}

/// `MultifaceBlock.hasFace`.
pub(super) fn has_face(state: u16, direction: Direction) -> bool {
    property(state, face_name(direction)) == Some("true")
}

/// `MultifaceBlock.canAttachTo(level, pos, direction)`.
fn attachable(level: &FeatureLevel<'_>, pos: BlockPos, direction: Direction) -> bool {
    can_attach_to(level.block(step(pos, direction)), direction)
}

/// `isValidStateForPlacement` of a multiface block whose block is `block` (registry id).
fn valid_for_placement(
    level: &FeatureLevel<'_>,
    block: u16,
    old: u16,
    pos: BlockPos,
    direction: Direction,
) -> bool {
    let supported = property(block, face_name(direction)).is_some();
    if !supported || (block_index(old) == block_index(block) && has_face(old, direction)) {
        return false;
    }
    attachable(level, pos, direction)
}

/// `MultifaceBlock.getStateForPlacement(oldState, level, pos, direction)`; `block` is the
/// block's default state.
pub(super) fn state_for_placement(
    level: &FeatureLevel<'_>,
    block: u16,
    old: u16,
    pos: BlockPos,
    direction: Direction,
) -> Option<u16> {
    if !valid_for_placement(level, block, old, pos, direction) {
        return None;
    }
    let base = if block_index(old) == block_index(block) {
        old
    } else if is_water_source(old) {
        with_property(block, "waterlogged", "true")
    } else {
        block
    };
    Some(with_property(base, face_name(direction), "true"))
}

/// The spread type order of a spreader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpreadType {
    SamePosition,
    SamePlane,
    WrapAround,
}

const DEFAULT_SPREAD_ORDER: [SpreadType; 3] = [
    SpreadType::SamePosition,
    SpreadType::SamePlane,
    SpreadType::WrapAround,
];

impl SpreadType {
    /// `getSpreadPos(pos, spreadDirection, fromFace)`: the position and face to spread to.
    fn spread_pos(
        self,
        pos: BlockPos,
        spread: Direction,
        from: Direction,
    ) -> (BlockPos, Direction) {
        match self {
            Self::SamePosition => (pos, spread),
            Self::SamePlane => (step(pos, spread), from),
            Self::WrapAround => (step(step(pos, spread), from), spread.opposite()),
        }
    }
}

/// A `MultifaceSpreader` and its configuration: the default one (glow lichen) or the sculk
/// vein's (with its own replacement rules and any non-vein block as a source).
#[derive(Debug, Clone, Copy)]
pub(super) struct Spreader {
    /// The default state of the multiface block that spreads.
    block: u16,
    sculk: bool,
    types: &'static [SpreadType],
}

impl Spreader {
    /// The default spreader of a multiface block (`new MultifaceSpreader(block)`), or the
    /// sculk vein's `veinSpreader`.
    pub(super) fn of(block: u16) -> Self {
        Self {
            block,
            sculk: name(block) == "minecraft:sculk_vein",
            types: &DEFAULT_SPREAD_ORDER,
        }
    }

    /// The sculk vein's `sameSpaceSpreader`.
    pub(super) fn sculk_same_space() -> Self {
        Self {
            block: default_state("minecraft:sculk_vein"),
            sculk: true,
            types: &[SpreadType::SamePosition],
        }
    }

    fn is_other_block_valid_as_source(&self, state: u16) -> bool {
        self.sculk && name(state) != "minecraft:sculk_vein"
    }

    fn can_spread_from(&self, state: u16, face: Direction) -> bool {
        self.is_other_block_valid_as_source(state) || has_face(state, face)
    }

    /// `stateCanBeReplaced`.
    fn state_can_be_replaced(
        &self,
        level: &FeatureLevel<'_>,
        source: BlockPos,
        placement: BlockPos,
        direction: Direction,
        existing: u16,
    ) -> bool {
        let default_rule = is_air(existing)
            || block_index(existing) == block_index(self.block)
            || (name(existing) == "minecraft:water" && is_water_source(existing));
        if !self.sculk {
            return default_rule;
        }
        let against = name(level.block(step(placement, direction)));
        if matches!(
            against,
            "minecraft:sculk" | "minecraft:sculk_catalyst" | "minecraft:moving_piston"
        ) {
            return false;
        }
        let manhattan = (source.x - placement.x).abs()
            + (source.y - placement.y).abs()
            + (source.z - placement.z).abs();
        if manhattan == 2 {
            let neighbour = step(source, direction.opposite());
            if face_sturdy(level.block(neighbour), direction) {
                return false;
            }
        }
        if has_fluid(existing) && !is_water_source(existing) {
            return false;
        }
        if in_tag(existing, "minecraft:fire") {
            return false;
        }
        is_replaceable(existing) || default_rule
    }

    /// `canSpreadInto`.
    fn can_spread_into(
        &self,
        level: &FeatureLevel<'_>,
        source: BlockPos,
        (pos, face): (BlockPos, Direction),
    ) -> bool {
        let existing = level.block(pos);
        self.state_can_be_replaced(level, source, pos, face, existing)
            && valid_for_placement(level, self.block, existing, pos, face)
    }

    /// `getSpreadFromFaceTowardDirection`.
    fn spread_from_face_toward(
        &self,
        level: &FeatureLevel<'_>,
        state: u16,
        pos: BlockPos,
        starting: Direction,
        spread: Direction,
    ) -> Option<(BlockPos, Direction)> {
        if axis(spread) == axis(starting) {
            return None;
        }
        if self.is_other_block_valid_as_source(state)
            || (has_face(state, starting) && !has_face(state, spread))
        {
            for kind in self.types {
                let target = kind.spread_pos(pos, spread, starting);
                if self.can_spread_into(level, pos, target) {
                    return Some(target);
                }
            }
        }
        None
    }

    /// `spreadToFace` / `placeBlock`.
    fn spread_to_face(
        &self,
        level: &mut FeatureLevel<'_>,
        (pos, face): (BlockPos, Direction),
        post_process: bool,
    ) -> bool {
        let old = level.block(pos);
        let Some(state) = state_for_placement(level, self.block, old, pos, face) else {
            return false;
        };
        if post_process {
            level.mark_post_processing(pos);
        }
        level.set_block(pos, state, UPDATE_CLIENTS)
    }

    /// `spreadFromFaceTowardDirection`.
    fn spread_toward(
        &self,
        level: &mut FeatureLevel<'_>,
        state: u16,
        pos: BlockPos,
        from: Direction,
        spread: Direction,
        post_process: bool,
    ) -> bool {
        self.spread_from_face_toward(level, state, pos, from, spread)
            .is_some_and(|target| self.spread_to_face(level, target, post_process))
    }

    /// `spreadFromFaceTowardRandomDirection`.
    pub(super) fn spread_toward_random(
        &self,
        level: &mut FeatureLevel<'_>,
        state: u16,
        pos: BlockPos,
        from: Direction,
        random: &mut Random,
        post_process: bool,
    ) -> bool {
        all_shuffled(random)
            .into_iter()
            .any(|spread| self.spread_toward(level, state, pos, from, spread, post_process))
    }

    /// `spreadAll`: the number of successful spreads from every face that can spread.
    pub(super) fn spread_all(
        &self,
        level: &mut FeatureLevel<'_>,
        state: u16,
        pos: BlockPos,
        post_process: bool,
    ) -> i64 {
        let mut count = 0;
        for face in DIRECTIONS {
            if !self.can_spread_from(state, face) {
                continue;
            }
            for spread in DIRECTIONS {
                if self.spread_toward(level, state, pos, face, spread, post_process) {
                    count += 1;
                }
            }
        }
        count
    }
}

/// A compiled `multiface_growth` feature.
#[derive(Debug)]
pub(super) struct MultifaceGrowth {
    block: u16,
    search_range: i32,
    valid_directions: Vec<Direction>,
    chance_of_spreading: f32,
    can_be_placed_on: BlockSet,
}

impl MultifaceGrowth {
    pub(super) fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        let block_name = field(object, "block")?
            .as_str()
            .ok_or_else(|| invalid("multiface_growth block must be a string"))?;
        block_named(block_name).ok_or_else(|| invalid("unknown multiface_growth block"))?;
        let mut valid_directions = Vec::new();
        if bool_or(object, "can_place_on_ceiling", false)? {
            valid_directions.push(Direction::Up);
        }
        if bool_or(object, "can_place_on_floor", false)? {
            valid_directions.push(Direction::Down);
        }
        if bool_or(object, "can_place_on_wall", false)? {
            valid_directions.extend(HORIZONTAL);
        }
        Ok(Self {
            block: default_state(block_name),
            search_range: int_or(object, "search_range", 10)?,
            valid_directions,
            chance_of_spreading: float_or(object, "chance_of_spreading", 0.5)?,
            can_be_placed_on: block_set(object, "can_be_placed_on")?,
        })
    }

    /// `placeGrowthIfPossible`.
    fn place_growth(
        &self,
        level: &mut FeatureLevel<'_>,
        pos: BlockPos,
        old: u16,
        random: &mut Random,
        directions: &[Direction],
    ) -> bool {
        for &direction in directions {
            if self
                .can_be_placed_on
                .contains(level.block(step(pos, direction)))
            {
                let Some(state) = state_for_placement(level, self.block, old, pos, direction)
                else {
                    return false;
                };
                level.set_block(pos, state, UPDATE_ALL);
                level.mark_post_processing(pos);
                if random.next_float() < self.chance_of_spreading {
                    Spreader::of(self.block)
                        .spread_toward_random(level, state, pos, direction, random, true);
                }
                return true;
            }
        }
        false
    }
}

fn is_air_or_water(state: u16) -> bool {
    is_air(state) || name(state) == "minecraft:water"
}

impl Placer for MultifaceGrowth {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        let origin_state = level.block(origin);
        if !is_air_or_water(origin_state) {
            return false;
        }
        let mut directions = self.valid_directions.clone();
        shuffle(&mut directions, random);
        if self.place_growth(level, origin, origin_state, random, &directions) {
            return true;
        }
        for &search in &directions {
            let mut placement: Vec<Direction> = self
                .valid_directions
                .iter()
                .copied()
                .filter(|direction| *direction != search.opposite())
                .collect();
            shuffle(&mut placement, random);
            for _ in 0..self.search_range {
                // Vanilla resets to the origin's neighbour on every step.
                let pos = step(origin, search);
                let state = level.block(pos);
                if !is_air_or_water(state) && block_index(state) != block_index(self.block) {
                    break;
                }
                if self.place_growth(level, pos, state, random, &placement) {
                    return true;
                }
            }
        }
        false
    }
}

/// The `vines` feature: a vine on the first non-down face, in direction order, with a block to
/// hang on.
#[derive(Debug)]
pub(super) struct Vines;

impl Placer for Vines {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        _random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        if !level.is_empty(origin) {
            return false;
        }
        for direction in DIRECTIONS {
            if direction != Direction::Down && attachable(level, origin, direction) {
                let vine = with_property(
                    default_state("minecraft:vine"),
                    face_name(direction),
                    "true",
                );
                level.set_block(origin, vine, UPDATE_CLIENTS);
                return true;
            }
        }
        false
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

    /// Flowing water is not a source. A multiface growth placed in it keeps
    /// `waterlogged=false` and a sculk vein does not spread into it; source water allows both.
    /// Both versions ask for a source (26.3: the still-water fluid is only ever a source).
    #[test]
    fn multiface_waterlogging_and_spread_want_a_water_source() {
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
                let pos = BlockPos::new(8, 1, 8);
                level.set_block(
                    BlockPos::new(8, 2, 8),
                    default_state("minecraft:stone"),
                    UPDATE_ALL,
                );
                let lichen = default_state("minecraft:glow_lichen");
                for (amount, source) in [("0", true), ("1", false), ("8", false)] {
                    let water = with_property(default_state("minecraft:water"), "level", amount);
                    level.set_block(pos, water, UPDATE_ALL);
                    let placed =
                        state_for_placement(&level, lichen, water, pos, Direction::Up).unwrap();
                    assert_eq!(
                        property(placed, "waterlogged") == Some("true"),
                        source,
                        "{version}: placement in water level {amount}"
                    );
                    assert_eq!(
                        Spreader::sculk_same_space().state_can_be_replaced(
                            &level,
                            pos,
                            pos,
                            Direction::Up,
                            water
                        ),
                        source,
                        "{version}: spread into water level {amount}"
                    );
                }
            });
        }
    }
}
