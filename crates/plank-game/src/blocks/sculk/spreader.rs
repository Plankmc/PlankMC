//! The sculk spreader (M11c2 SC): vanilla's `SculkSpreader` and `ChargeCursor`.
//!
//! A catalyst owns a [`SculkSpreader`]: a list of charge cursors, each a position, a charge, a
//! decay delay, an update delay and the faces of the multiface block it sits in. Each tick the
//! catalyst calls [`SculkSpreader::update_cursors`], which updates every cursor in list order:
//!
//! 1. a cursor further than 1024 blocks (chessboard) from the catalyst is dropped;
//! 2. [`ChargeCursor::update`]: with an update delay, one less; otherwise the block under the
//!    cursor is asked (through `SculkBehaviour`) to spread a vein and to use the charge, then
//!    the cursor may move to a random neighbour (the shuffled 18 non-corner offsets), the
//!    block's decay delay and spread delay update;
//! 3. cursors that end on the same position merge (unless world generation, or past 1000
//!    charge), and every position with charge emits its particle level event.
//!
//! The draw order is the highest-risk piece of the package: every `nextInt` of the level random
//! happens exactly where vanilla draws it (see the numbered comments in [`ChargeCursor::update`]
//! and [`SculkSpreader::update_cursors`]).

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::blocks::families::state::{self, in_tag};
use crate::blocks::sculk::{
    SculkBehaviour, behaviour, dist_chessboard, dist_manhattan, dist_sqr, offset_pos, relative,
    shuffled,
};
use crate::loot::random::LegacyRandom;
use crate::world::{BlockWorld, Direction};

/// `SculkSpreader.MAX_GROWTH_RATE_RADIUS`: the radius of the growth penalty.
pub const MAX_GROWTH_RATE_RADIUS: i32 = 24;
/// `SculkSpreader.MAX_CHARGE`: the most charge one cursor holds.
pub const MAX_CHARGE: i32 = 1000;
/// `SculkSpreader.MAX_DECAY_FACTOR`.
pub const MAX_DECAY_FACTOR: f32 = 0.5;
/// `SculkSpreader.MAX_CURSORS`.
pub const MAX_CURSORS: usize = 32;
/// `SculkSpreader.SHRIEKER_PLACEMENT_RATE`: one growth in this many is a shrieker.
pub const SHRIEKER_PLACEMENT_RATE: i32 = 11;
/// `SculkSpreader.MAX_CURSOR_DISTANCE`.
pub const MAX_CURSOR_DISTANCE: i32 = 1024;
/// `ChargeCursor.MAX_CURSOR_DECAY_DELAY`.
pub const MAX_CURSOR_DECAY_DELAY: i32 = 1;
/// `ChargeCursor.MAX_WORLDGEN_SPREAD`: the world-generation spread limit, squared.
const MAX_WORLDGEN_SPREAD: i32 = 12;

/// The 18 non-corner neighbour offsets, in `BlockPos.betweenClosedStream` order.
const NON_CORNER_NEIGHBOURS: [(i32, i32, i32); 18] = [
    (0, -1, -1),
    (-1, 0, -1),
    (0, 0, -1),
    (1, 0, -1),
    (0, 1, -1),
    (-1, -1, 0),
    (0, -1, 0),
    (1, -1, 0),
    (-1, 0, 0),
    (1, 0, 0),
    (-1, 1, 0),
    (0, 1, 0),
    (1, 1, 0),
    (0, -1, 1),
    (-1, 0, 1),
    (0, 0, 1),
    (1, 0, 1),
    (0, 1, 1),
];

/// A set of faces of a multiface block (`Set<Direction>`), as vanilla's `EnumSet` iterates
/// them: direction ordinal order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FaceSet(u8);

impl FaceSet {
    /// No face.
    pub const EMPTY: Self = Self(0);

    /// The set of `directions`.
    pub fn of(directions: impl IntoIterator<Item = Direction>) -> Self {
        let mut set = Self::EMPTY;
        for direction in directions {
            set.insert(direction);
        }
        set
    }

    /// Whether no face is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether `direction` is set.
    pub const fn contains(self, direction: Direction) -> bool {
        self.0 & (1 << direction.ordinal()) != 0
    }

    /// Sets `direction`.
    pub fn insert(&mut self, direction: Direction) {
        self.0 |= 1 << direction.ordinal();
    }

    /// The faces in ordinal order.
    pub fn iter(self) -> impl Iterator<Item = Direction> {
        Direction::ALL
            .into_iter()
            .filter(move |direction| self.contains(*direction))
    }

    /// The face bitmask vanilla sends in level event 3006 (`MultifaceBlock.pack`).
    pub const fn pack(self) -> i32 {
        self.0 as i32
    }

    /// `MultifaceBlock.unpack`.
    pub fn unpack(data: i32) -> Self {
        match u8::try_from(data & 0x3F) {
            Ok(faces) => Self(faces),
            Err(_) => Self::EMPTY,
        }
    }

    /// The saved list of face names (`Direction.CODEC` list).
    pub fn encode(self) -> Tag {
        Tag::List(
            self.iter()
                .map(|direction| Tag::String(state::dir_name(direction).to_owned()))
                .collect(),
        )
    }

    /// Reads [`FaceSet::encode`]; unknown names are dropped, like the lenient codec.
    pub fn decode(tag: &Tag) -> Self {
        let Tag::List(entries) = tag else {
            return Self::EMPTY;
        };
        let mut set = Self::EMPTY;
        for entry in entries {
            let Tag::String(name) = entry else {
                continue;
            };
            if let Some(direction) = state::dir_from_name(name) {
                set.insert(direction);
            }
        }
        set
    }
}

/// `SculkBlock.getDecayPenalty`: more charge is lost further from the catalyst.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "vanilla works in floats and truncates the penalty"
)]
pub fn decay_penalty(
    rules: &SculkSpreader,
    cell: BlockPos,
    catalyst_pos: BlockPos,
    charge_amount: i32,
) -> i32 {
    // The widest reach is settled first: it only reads the calm radius. The
    // float order below is pinned: the double root is narrowed to f32 before
    // the calm radius comes off, both parts are squared, and the capped
    // share then scales the charge before truncation.
    let calm_radius = rules.no_growth_radius;
    let widest_reach = (MAX_GROWTH_RATE_RADIUS - calm_radius) as f32;
    let widest_reach_sq = widest_reach * widest_reach;
    let distance_from_catalyst = (dist_sqr(cell, catalyst_pos) as f64).sqrt() as f32;
    let past_calm = distance_from_catalyst - calm_radius as f32;
    let past_calm_sq = past_calm * past_calm;
    let capped_share = (past_calm_sq / widest_reach_sq).min(1.0);
    let charge_lost = (charge_amount as f32 * capped_share * MAX_DECAY_FACTOR) as i32;
    charge_lost.max(1)
}

/// `SculkSpreader`.
#[derive(Debug, Clone, PartialEq)]
pub struct SculkSpreader {
    /// `isWorldGeneration`: world-generation spread (features) instead of the catalyst's.
    pub is_world_generation: bool,
    /// The tag of blocks a spread may replace (`replaceableBlocks`).
    pub replaceable_blocks: &'static str,
    /// `growthSpawnCost`: charge spent per growth.
    pub growth_spawn_cost: i32,
    /// `noGrowthRadius`: no growth (and a decay penalty) this close to the catalyst.
    pub no_growth_radius: i32,
    /// `chargeDecayRate`: one charge decay in this many uses.
    pub charge_decay_rate: i32,
    /// `additionalDecayRate`: one extra decay in this many.
    pub additional_decay_rate: i32,
    /// `canPlaceShriekers`: false for the world-generation spreader in 26.4 (which then
    /// draws no shrieker roll at all).
    pub can_place_shriekers: bool,
    cursors: Vec<ChargeCursor>,
}

impl SculkSpreader {
    /// A spreader with vanilla's parameters.
    pub fn new(
        is_world_generation: bool,
        replaceable_blocks: &'static str,
        growth_spawn_cost: i32,
        no_growth_radius: i32,
        charge_decay_rate: i32,
        additional_decay_rate: i32,
    ) -> Self {
        Self::new_with_shriekers(
            is_world_generation,
            replaceable_blocks,
            growth_spawn_cost,
            no_growth_radius,
            charge_decay_rate,
            additional_decay_rate,
            true,
        )
    }

    /// [`Self::new`] with the `canPlaceShriekers` flag (26.4's second constructor).
    #[allow(clippy::too_many_arguments, reason = "vanilla's constructor")]
    pub fn new_with_shriekers(
        is_world_generation: bool,
        replaceable_blocks: &'static str,
        growth_spawn_cost: i32,
        no_growth_radius: i32,
        charge_decay_rate: i32,
        additional_decay_rate: i32,
        can_place_shriekers: bool,
    ) -> Self {
        Self {
            is_world_generation,
            replaceable_blocks,
            growth_spawn_cost,
            no_growth_radius,
            charge_decay_rate,
            additional_decay_rate,
            can_place_shriekers,
            cursors: Vec::new(),
        }
    }

    /// `createLevelSpreader`: the catalyst's (and the sculk patch's).
    pub fn level() -> Self {
        Self::new(false, "minecraft:sculk_replaceable", 10, 4, 10, 5)
    }

    /// `createWorldGenSpreader`: no shriekers in 26.4 (the flag is set, and 26.3 ignores it).
    pub fn world_gen() -> Self {
        Self::new_with_shriekers(
            true,
            "minecraft:sculk_replaceable_world_gen",
            50,
            1,
            5,
            10,
            false,
        )
    }

    /// The cursors.
    pub fn cursors(&self) -> &[ChargeCursor] {
        &self.cursors
    }

    /// Forgets every cursor.
    pub fn clear(&mut self) {
        self.cursors.clear();
    }

    /// Reads the cursors of `cursors` (at most 32), replacing the current list.
    pub fn load(&mut self, nbt: &Compound) {
        self.cursors.clear();
        let Some(Tag::List(entries)) = nbt.get("cursors") else {
            return;
        };
        for entry in entries.iter().take(MAX_CURSORS) {
            if let Tag::Compound(cursor) = entry
                && let Some(cursor) = ChargeCursor::decode(cursor)
            {
                self.cursors.push(cursor);
            }
        }
    }

    /// Writes `cursors` as the list of the cursor compounds.
    pub fn save(&self, nbt: &mut Compound) {
        nbt.insert(
            "cursors",
            Tag::List(self.cursors.iter().map(ChargeCursor::encode).collect()),
        );
    }

    /// `addCursors`: splits `charge` into cursors of at most 1000 at `start_pos`.
    pub fn add_cursors(&mut self, start_pos: BlockPos, mut charge: i32) {
        while charge > 0 {
            let current = charge.min(MAX_CHARGE);
            self.add_cursor(ChargeCursor::new(start_pos, current));
            charge -= current;
        }
    }

    fn add_cursor(&mut self, cursor: ChargeCursor) {
        if self.cursors.len() < MAX_CURSORS {
            self.cursors.push(cursor);
        }
    }

    /// `updateCursors`: one tick of every cursor; see the module documentation.
    pub fn update_cursors(
        &mut self,
        world: &mut dyn BlockWorld,
        origin_pos: BlockPos,
        spread_veins: bool,
    ) {
        if self.cursors.is_empty() {
            return;
        }
        // The level random is used throughout: take it out while the cursors run.
        let mut random = std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
        let mut processed: Vec<ChargeCursor> = Vec::new();
        let mut mergeable: Vec<(BlockPos, usize)> = Vec::new();
        let mut charge_map: Vec<(BlockPos, i32)> = Vec::new();

        for mut cursor in std::mem::take(&mut self.cursors) {
            if dist_chessboard(cursor.pos, origin_pos) > MAX_CURSOR_DISTANCE {
                continue;
            }
            cursor.update(world, origin_pos, &mut random, self, spread_veins);
            if cursor.charge <= 0 {
                level_event(world, 3006, cursor.pos, 0);
                continue;
            }
            let pos = cursor.pos;
            match charge_map.iter_mut().find(|(at, _)| *at == pos) {
                Some((_, count)) => *count += cursor.charge,
                None => charge_map.push((pos, cursor.charge)),
            }
            match mergeable.iter().find(|(at, _)| *at == pos) {
                None => {
                    mergeable.push((pos, processed.len()));
                    processed.push(cursor);
                }
                Some(&(_, index)) => {
                    if !self.is_world_generation
                        && cursor.charge + processed[index].charge <= MAX_CHARGE
                    {
                        let other = cursor.clone();
                        processed[index].merge_with(&other);
                    } else {
                        let new_index = processed.len();
                        processed.push(cursor);
                        if processed[new_index].charge < processed[index].charge
                            && let Some((_, slot)) = mergeable.iter_mut().find(|(at, _)| *at == pos)
                        {
                            *slot = new_index;
                        }
                    }
                }
            }
        }

        for (pos, charge) in charge_map {
            let faces = mergeable
                .iter()
                .find(|(at, _)| *at == pos)
                .and_then(|(_, index)| processed[*index].facings);
            if charge > 0 {
                let Some(face_set) = faces else {
                    continue;
                };
                // `(int)(Math.log1p(charge) / 2.3F) + 1`, the float constant widened.
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "vanilla truncates the float to an int"
                )]
                let num_particles = (f64::from(charge).ln_1p() / f64::from(2.3_f32)) as i32 + 1;
                let data = (num_particles << 6) + face_set.pack();
                level_event(world, 3006, pos, data);
            }
        }

        self.cursors = processed;
        world.context().random = random;
    }
}

/// A `levelEvent(3006, pos, data)` of the spreader (the particle of a cursor).
pub fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos, data: i32) {
    world
        .context()
        .events
        .push(crate::world::events::WorldEvent::LevelEvent {
            event,
            pos,
            data,
            global: false,
            except: None,
        });
}

/// `SculkSpreader.ChargeCursor`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChargeCursor {
    /// The block it sits in.
    pub pos: BlockPos,
    /// The charge left.
    pub charge: i32,
    /// Ticks before its next step.
    pub update_delay: i32,
    /// Delay before the charge starts decaying.
    pub decay_delay: i32,
    /// The faces of the multiface block it sits in, `None` before the first step.
    pub facings: Option<FaceSet>,
}

impl ChargeCursor {
    /// A cursor at `pos` with `charge` (decay delay 1, no update delay, no facings).
    pub fn new(pos: BlockPos, charge: i32) -> Self {
        Self {
            pos,
            charge,
            update_delay: 0,
            decay_delay: MAX_CURSOR_DECAY_DELAY,
            facings: None,
        }
    }

    /// The saved form (`ChargeCursor.CODEC`): `pos`, then `charge`, `decay_delay`,
    /// `update_delay` and `facings` when they differ from their defaults.
    pub fn encode(&self) -> Tag {
        let mut compound = Compound::new().with(
            "pos",
            Tag::IntArray(vec![self.pos.x, self.pos.y, self.pos.z]),
        );
        if self.charge != 0 {
            compound.insert("charge", self.charge);
        }
        if self.decay_delay != MAX_CURSOR_DECAY_DELAY {
            compound.insert("decay_delay", self.decay_delay);
        }
        if self.update_delay != 0 {
            compound.insert("update_delay", self.update_delay);
        }
        if let Some(facings) = self.facings {
            compound.insert("facings", facings.encode());
        }
        Tag::Compound(compound)
    }

    /// Reads [`ChargeCursor::encode`] (clamped like the codec: charge 0..=1000, decay delay
    /// 0..=1, update delay non-negative); `None` without a `pos`.
    pub fn decode(compound: &Compound) -> Option<Self> {
        let pos = compound.int_array("pos")?;
        let [x, y, z] = pos else {
            return None;
        };
        Some(Self {
            pos: BlockPos::new(*x, *y, *z),
            charge: compound.int("charge").unwrap_or(0).clamp(0, MAX_CHARGE),
            decay_delay: compound
                .int("decay_delay")
                .unwrap_or(MAX_CURSOR_DECAY_DELAY)
                .clamp(0, MAX_CURSOR_DECAY_DELAY),
            update_delay: compound.int("update_delay").unwrap_or(0).max(0),
            facings: compound.get("facings").map(FaceSet::decode),
        })
    }

    /// `mergeWith`: the charges add and the shortest update delay wins.
    pub fn merge_with(&mut self, other: &Self) {
        self.charge += other.charge;
        self.update_delay = self.update_delay.min(other.update_delay);
    }

    /// `isPosUnreasonable`: more than 1024 blocks (chessboard) from the catalyst.
    pub fn is_pos_unreasonable(&self, origin_pos: BlockPos) -> bool {
        dist_chessboard(self.pos, origin_pos) > MAX_CURSOR_DISTANCE
    }

    /// `shouldUpdate`: a positive charge, always for world generation, otherwise only
    /// while the chunk at `pos` is block ticking (vanilla asks the position passed in,
    /// which is the catalyst's, not the cursor's).
    fn should_update(&self, world: &dyn BlockWorld, pos: BlockPos, is_world_gen: bool) -> bool {
        if self.charge <= 0 {
            return false;
        }
        if is_world_gen {
            return true;
        }
        world.is_block_ticking(pos.chunk())
    }

    /// The spread at the cursor's block: reads the block, lets it try to spread a vein,
    /// refreshes state and behaviour when the spread may have changed the block, then
    /// plays the spread sound. Returns the state and behaviour for the charge step.
    fn spread_at_cursor_block(
        &self,
        world: &mut dyn BlockWorld,
        is_world_gen: bool,
        spread_veins: bool,
    ) -> (u16, &'static dyn SculkBehaviour) {
        let mut standing_state = world.state(self.pos);
        let mut standing_behaviour = behaviour(standing_state);
        if spread_veins
            && standing_behaviour.attempt_spread_vein(
                world,
                self.pos,
                standing_state,
                self.facings,
                is_world_gen,
            )
        {
            if standing_behaviour.can_change_block_state_on_spread() {
                standing_state = world.state(self.pos);
                standing_behaviour = behaviour(standing_state);
            }
            play_spread_sound(world, self.pos);
        }
        (standing_state, standing_behaviour)
    }

    /// `update`: one cursor step; see the module documentation for the order.
    pub fn update(
        &mut self,
        world: &mut dyn BlockWorld,
        catalyst_pos: BlockPos,
        random: &mut LegacyRandom,
        spreader: &SculkSpreader,
        spread_veins: bool,
    ) {
        // The delay gate comes first: a waiting cursor reads no state and draws nothing.
        if !self.should_update(world, catalyst_pos, spreader.is_world_generation) {
            return;
        }
        if self.update_delay > 0 {
            self.update_delay -= 1;
            return;
        }
        // Spreading happens before the charge is spent, and the refreshed state after a
        // spread is the one the charge step sees.
        let (mut cursor_block_state, cursor_block_behaviour) =
            self.spread_at_cursor_block(world, spreader.is_world_generation, spread_veins);
        self.charge = cursor_block_behaviour.attempt_use_charge(
            self,
            world,
            catalyst_pos,
            random,
            spreader,
            spread_veins,
        );
        if self.charge <= 0 {
            cursor_block_behaviour.on_discharged(world, cursor_block_state, self.pos, random);
            return;
        }
        // The move is chosen before anything discharges: discharge at the old
        // block still comes first when it happens. A world-generation cursor
        // with nowhere to move is spent here, before the delay updates below.
        let moved_to = valid_movement_pos(world, self.pos, random, catalyst_pos, spreader);
        if moved_to.is_none() && spreader.is_world_generation {
            cursor_block_behaviour.on_discharged(world, cursor_block_state, self.pos, random);
            self.charge = 0;
            return;
        }
        if let Some(destination) = moved_to {
            cursor_block_behaviour.on_discharged(world, cursor_block_state, self.pos, random);
            self.pos = destination;
            cursor_block_state = world.state(destination);
        }
        if is_sculk_behaviour_block(cursor_block_state) {
            self.facings = Some(available_faces(cursor_block_state));
        }
        self.decay_delay = cursor_block_behaviour.update_decay_delay(self.decay_delay);
        self.update_delay = cursor_block_behaviour.sculk_spread_delay();
    }
}

/// `getValidMovementPos`: the shuffled non-corner neighbours, keeping the last one whose
/// block is a [`SculkBehaviour`] and whose way is unobstructed, stopping at one with
/// substrate access; `None` when nothing moved.
fn valid_movement_pos(
    world: &mut dyn BlockWorld,
    cursor_home: BlockPos,
    random: &mut LegacyRandom,
    catalyst_pos: BlockPos,
    growth_rules: &SculkSpreader,
) -> Option<BlockPos> {
    // The shuffle draws are spent before any neighbour is looked at; the scan then runs
    // in that order, and a qualifying neighbour is remembered before the substrate
    // test decides whether to stop (the reach test precedes the state read, and the
    // obstruction test only runs for behaviour blocks).
    let mut remembered: Option<BlockPos> = None;
    for neighbour_step in shuffled(&NON_CORNER_NEIGHBOURS, random) {
        let neighbour_cell = offset_pos(cursor_home, neighbour_step);
        if !can_move_to_pos(catalyst_pos, neighbour_cell, growth_rules) {
            continue;
        }
        let neighbour_state = world.state(neighbour_cell);
        if !is_sculk_behaviour_block(neighbour_state) {
            continue;
        }
        if !is_movement_unobstructed(world.as_dyn(), cursor_home, neighbour_cell) {
            continue;
        }
        remembered = Some(neighbour_cell);
        if crate::blocks::sculk::vein::has_substrate_access(
            world.as_dyn(),
            neighbour_state,
            neighbour_cell,
        ) {
            break;
        }
    }
    remembered
}

/// Whether the block of `state` implements `SculkBehaviour` (it always does in Plank, but
/// vanilla's check is `instanceof`, and the moving piston for instance does not).
pub fn is_sculk_behaviour_block(state: u16) -> bool {
    matches!(
        state::name(state),
        crate::blocks::sculk::SCULK | crate::blocks::sculk::SCULK_VEIN
    )
}

/// `MultifaceBlock.availableFaces`: the set faces of a multiface state (empty for other
/// blocks).
pub fn available_faces(state: u16) -> FaceSet {
    let mut faces = FaceSet::EMPTY;
    for direction in Direction::ALL {
        if state::get_bool(state, state::dir_name(direction)) {
            faces.insert(direction);
        }
    }
    faces
}

/// `canMoveToPos`: world generation stays within 12 blocks (XZ) of the catalyst.
fn can_move_to_pos(origin: BlockPos, target: BlockPos, spreader: &SculkSpreader) -> bool {
    if !spreader.is_world_generation {
        return true;
    }
    let dx = origin.x - target.x;
    let dz = origin.z - target.z;
    dx * dx + dz * dz <= MAX_WORLDGEN_SPREAD * MAX_WORLDGEN_SPREAD
}

/// `isMovementUnobstructed`: a step to an adjacent block is free; a diagonal one needs one of
/// the two straight ways free.
fn is_movement_unobstructed(
    world: &dyn BlockWorld,
    origin_cell: BlockPos,
    destination_cell: BlockPos,
) -> bool {
    if dist_manhattan(origin_cell, destination_cell) == 1 {
        return true;
    }
    let sideways = destination_cell.x - origin_cell.x;
    let up_down = destination_cell.y - origin_cell.y;
    let north_south = destination_cell.z - origin_cell.z;
    // The straight way along an axis follows the sign of its component: a tested
    // axis with a zero component steps in its positive direction.
    let straight_way = |axis: usize, amount: i32| match (axis, amount >= 0) {
        (0, true) => Direction::East,
        (0, false) => Direction::West,
        (1, true) => Direction::Up,
        (1, false) => Direction::Down,
        (2, true) => Direction::South,
        _ => Direction::North,
    };
    // The first idle axis (x before y, otherwise z) is skipped; the other two straight
    // ways are tried in axis order, and the first clear one frees the step.
    let skipped_axis = if sideways == 0 {
        0
    } else if up_down == 0 {
        1
    } else {
        2
    };
    for (axis, amount) in [(0, sideways), (1, up_down), (2, north_south)] {
        if axis == skipped_axis {
            continue;
        }
        if is_unobstructed(world, origin_cell, straight_way(axis, amount)) {
            return true;
        }
    }
    false
}

/// `isUnobstructed`: the block in `direction` does not have a sturdy face towards `from`.
fn is_unobstructed(world: &dyn BlockWorld, from: BlockPos, direction: Direction) -> bool {
    let test_pos = relative(from, direction);
    !state::sturdy_at(world, test_pos, direction.opposite())
}

/// `level.playSound(null, pos, SoundEvents.SCULK_BLOCK_SPREAD, BLOCKS, 1, 1)`.
fn play_spread_sound(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(sound) = crate::blocks::sign::sound_id("minecraft:block.sculk.spread") else {
        return;
    };
    world
        .context()
        .events
        .push(crate::world::events::WorldEvent::Sound {
            sound,
            source: crate::world::events::SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
}

/// Whether the block of `state` is in the replaceable tag of `spreader` (`state.is(tag)`).
pub fn is_replaceable(state: u16, spreader: &SculkSpreader) -> bool {
    in_tag(state, spreader.replaceable_blocks)
}

#[cfg(test)]
mod tests;
