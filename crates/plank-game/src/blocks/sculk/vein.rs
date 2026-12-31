//! The sculk vein (M11c2 SC): vanilla's `SculkVeinBlock` and the multiface spreader it uses.
//!
//! `spread_all` is `MultifaceSpreader.spreadAll`: for every direction the source block has a
//! face towards (or every direction when the source is not a vein), spread towards every
//! direction. One placement walks the spread types in order ([`SpreadType`]: the same
//! position, the same plane, wrapped around) and places the vein state the multiface rules
//! allow ([`get_state_for_placement`]).
//!
//! The vein's config (`SculkVeinSpreaderConfig`'s rules, as free functions here) also
//! decides what a placement may replace: not sculk, a catalyst or a moving piston; a
//! non-water fluid or fire never; and a block two blocks away from the source only when the
//! face behind the placement is not sturdy.

use plank_types::BlockPos;

use crate::blocks::families::state::{self, get_bool, in_static_tag, name};
use crate::blocks::families::tier2_multiface;
use crate::blocks::sculk::{
    SCULK, SCULK_CATALYST, SCULK_VEIN, SculkBehaviour, dist_manhattan, relative, shuffled,
};
use crate::blocks::sign::sound_id;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction};

/// How a spread position is derived from the source position, the spread direction and the
/// face it started from (`MultifaceSpreader.SpreadType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpreadType {
    /// The same block, towards the spread direction.
    SamePosition,
    /// The neighbour in the spread direction, on the starting face.
    SamePlane,
    /// The neighbour in the spread direction, then in the starting face.
    WrapAround,
}

impl SpreadType {
    /// `getSpreadPos`.
    pub fn spread_pos(self, pos: BlockPos, spread: Direction, from_face: Direction) -> SpreadPos {
        match self {
            Self::SamePosition => SpreadPos { pos, face: spread },
            Self::SamePlane => SpreadPos {
                pos: relative(pos, spread),
                face: from_face,
            },
            Self::WrapAround => SpreadPos {
                pos: relative(relative(pos, spread), from_face),
                face: spread.opposite(),
            },
        }
    }
}

/// The spread types of a vein spreader: the full order ([`DEFAULT_SPREAD_ORDER`]) or only the
/// same position (`SAME_POSITION`).
pub const DEFAULT_SPREAD_ORDER: [SpreadType; 3] = [
    SpreadType::SamePosition,
    SpreadType::SamePlane,
    SpreadType::WrapAround,
];
/// The same-position order (the vein's `sameSpaceSpreader`).
pub const SAME_POSITION_ORDER: [SpreadType; 1] = [SpreadType::SamePosition];

/// One spread position: a block and the face to place there (`MultifaceSpreader.SpreadPos`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpreadPos {
    /// Where.
    pub pos: BlockPos,
    /// Which face.
    pub face: Direction,
}

/// The multiface spreader of sculk veins (`MultifaceSpreader` with the vein's config).
#[derive(Debug, Clone, Copy)]
pub struct MultifaceSpreader {
    /// The spread types this spreader tries, in order.
    pub spread_types: &'static [SpreadType],
}

impl MultifaceSpreader {
    /// The vein spreader (`DEFAULT_SPREAD_ORDER`).
    pub const VEIN: Self = Self {
        spread_types: &DEFAULT_SPREAD_ORDER,
    };
    /// The same-position spreader.
    pub const SAME_SPACE: Self = Self {
        spread_types: &SAME_POSITION_ORDER,
    };

    /// `spreadAll`: the number of placed faces.
    pub fn spread_all(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        post_process: bool,
    ) -> usize {
        let mut placed = 0;
        for face_direction in Direction::ALL {
            if !can_spread_from(state, face_direction) {
                continue;
            }
            for spread_direction in Direction::ALL {
                if self
                    .spread_from_face_toward_direction(
                        world,
                        state,
                        pos,
                        face_direction,
                        spread_direction,
                        post_process,
                    )
                    .is_some()
                {
                    placed += 1;
                }
            }
        }
        placed
    }

    /// `spreadFromFaceTowardDirection`: one spread, `None` when nothing was placed.
    pub fn spread_from_face_toward_direction(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        from_face: Direction,
        spread_direction: Direction,
        post_process: bool,
    ) -> Option<SpreadPos> {
        let spread = self.get_spread_from_face_toward_direction(
            world,
            state,
            pos,
            from_face,
            spread_direction,
        )?;
        self.spread_to_face(world, spread, post_process)
    }

    /// `getSpreadFromFaceTowardDirection`: the first spread type whose placement can spread
    /// into the target.
    pub fn get_spread_from_face_toward_direction(
        &self,
        world: &dyn BlockWorld,
        starting_state: u16,
        starting_cell: BlockPos,
        first_face: Direction,
        travel_direction: Direction,
    ) -> Option<SpreadPos> {
        // The axis check comes first, then whether the source may spread from
        // the first face at all; the spread kinds are tried in their stored
        // order and the first landing that accepts a vein wins.
        if state::axis(travel_direction) == state::axis(first_face) {
            return None;
        }
        let source_may_spread = is_other_block_valid_as_source(starting_state)
            || has_face(starting_state, first_face) && !has_face(starting_state, travel_direction);
        if !source_may_spread {
            return None;
        }
        for kind in self.spread_types {
            let landing = kind.spread_pos(starting_cell, travel_direction, first_face);
            if can_spread_into(world, starting_cell, landing) {
                return Some(landing);
            }
        }
        None
    }

    /// `spreadToFace`: places the vein at the spread position.
    pub fn spread_to_face(
        &self,
        world: &mut dyn BlockWorld,
        spread: SpreadPos,
        post_process: bool,
    ) -> Option<SpreadPos> {
        let old_state = world.state(spread.pos);
        self.place_block(world, spread, old_state, post_process)
            .then_some(spread)
    }

    /// `placeBlock`: writes the placement state with flags 2 (clients only), after a
    /// post-processing mark for world generation (the marks are the world generator's; a
    /// catalyst spread never has `post_process`).
    pub fn place_block(
        &self,
        world: &mut dyn BlockWorld,
        spread: SpreadPos,
        old_state: u16,
        post_process: bool,
    ) -> bool {
        let Some(spread_state) = get_state_for_placement(world, old_state, spread.pos, spread.face)
        else {
            return false;
        };
        let _ = post_process;
        world.set_block_default(spread.pos, spread_state, UpdateFlags::CLIENTS)
    }
}

/// `MultifaceBlock.hasFace` (a face property absent from the block reads false).
pub fn has_face(state: u16, face: Direction) -> bool {
    get_bool(state, state::dir_name(face))
}

/// `MultifaceBlock.hasAnyFace`.
pub fn has_any_face(state: u16) -> bool {
    Direction::ALL.into_iter().any(|face| has_face(state, face))
}

/// `SculkVeinSpreaderConfig.isOtherBlockValidAsSource`: anything but a vein.
pub fn is_other_block_valid_as_source(state: u16) -> bool {
    name(state) != SCULK_VEIN
}

/// `SpreadConfig.canSpreadFrom`: the source is another block, or has the starting face.
pub fn can_spread_from(state: u16, face: Direction) -> bool {
    is_other_block_valid_as_source(state) || has_face(state, face)
}

/// `MultifaceBlock.isValidStateForPlacement`.
pub fn is_valid_state_for_placement(
    world: &dyn BlockWorld,
    block_at_cell: u16,
    placement_cell: BlockPos,
    placement_face: Direction,
) -> bool {
    // The support cell is settled first (pure offset arithmetic); a vein that
    // already carries this face refuses a second one, and only then is the
    // supporting neighbour read for the attach test.
    let support_cell = relative(placement_cell, placement_face);
    let face_already_present = state::same_block(block_at_cell, default_vein_state())
        && has_face(block_at_cell, placement_face);
    if face_already_present {
        return false;
    }
    tier2_multiface::can_attach_to(world.state(support_cell), placement_face)
}

/// `MultifaceBlock.getStateForPlacement(oldState, level, placementPos, placementDirection)`.
pub fn get_state_for_placement(
    world: &dyn BlockWorld,
    old_state: u16,
    placement_pos: BlockPos,
    placement_direction: Direction,
) -> Option<u16> {
    if !is_valid_state_for_placement(world, old_state, placement_pos, placement_direction) {
        return None;
    }
    let mut new_state = if state::same_block(old_state, default_vein_state()) {
        old_state
    } else if state::is_water_source(old_state) {
        state::with_bool(default_vein_state(), "waterlogged", true)
    } else {
        default_vein_state()
    };
    new_state = state::with_bool(new_state, state::dir_name(placement_direction), true);
    Some(new_state)
}

/// The default state of `minecraft:sculk_vein`.
fn default_vein_state() -> u16 {
    plank_data::default_state!(SCULK_VEIN).unwrap_or(0)
}

/// `SculkVeinSpreaderConfig.canSpreadInto` = `stateCanBeReplaced` and the multiface
/// placement check.
pub fn can_spread_into(world: &dyn BlockWorld, source_pos: BlockPos, spread: SpreadPos) -> bool {
    let existing_state = world.state(spread.pos);
    state_can_be_replaced(world, source_pos, spread.pos, spread.face, existing_state)
        && is_valid_state_for_placement(world, existing_state, spread.pos, spread.face)
}

/// `SculkVeinSpreaderConfig.stateCanBeReplaced`.
pub fn state_can_be_replaced(
    world: &dyn BlockWorld,
    source_pos: BlockPos,
    placement_pos: BlockPos,
    placement_direction: Direction,
    existing_state: u16,
) -> bool {
    let against_state = world.state(relative(placement_pos, placement_direction));
    if matches!(
        name(against_state),
        SCULK | SCULK_CATALYST | "minecraft:moving_piston"
    ) {
        return false;
    }
    if dist_manhattan(source_pos, placement_pos) == 2 {
        let neighbour_pos = relative(source_pos, placement_direction.opposite());
        if state::sturdy_at(world, neighbour_pos, placement_direction) {
            return false;
        }
    }
    if !state::fluid_empty(existing_state) && !state::is_water(existing_state) {
        return false;
    }
    if in_static_tag(existing_state, "minecraft:fire") {
        return false;
    }
    state::replaceable(existing_state)
        || default_state_can_be_replaced(world, placement_pos, existing_state)
}

/// `DefaultSpreaderConfig.stateCanBeReplaced`: air, the vein itself, or a water source.
fn default_state_can_be_replaced(
    world: &dyn BlockWorld,
    placement_pos: BlockPos,
    existing_state: u16,
) -> bool {
    let _ = (world, placement_pos);
    state::is_air(existing_state)
        || (state::same_block(existing_state, default_vein_state()))
        || (name(existing_state) == "minecraft:water" && state::is_water_source(existing_state))
}

/// `SculkVeinBlock.regrow`: the faces of `faces` that can attach, as a new vein state.
pub fn regrow(
    world: &mut dyn BlockWorld,
    growth_cell: BlockPos,
    state_being_replaced: u16,
    requested_faces: super::FaceSet,
) -> bool {
    // Which faces attach is settled first, in the given face order; only then is the
    // regrown state built from them (building it is pure, so settling the tests up
    // front changes nothing observable). When none attach, nothing is placed.
    let mut faces_that_attach: Vec<Direction> = Vec::new();
    for requested_face in requested_faces.iter() {
        let neighbour_state = world.state(relative(growth_cell, requested_face));
        if tier2_multiface::can_attach_to(neighbour_state, requested_face) {
            faces_that_attach.push(requested_face);
        }
    }
    let at_least_one_attaches = !faces_that_attach.is_empty();
    if !at_least_one_attaches {
        return false;
    }
    let mut new_vein_state = default_vein_state();
    for attachable_face in faces_that_attach {
        new_vein_state = state::with_bool(new_vein_state, state::dir_name(attachable_face), true);
    }
    if !state::fluid_empty(state_being_replaced) {
        new_vein_state = state::with_bool(new_vein_state, "waterlogged", true);
    }
    world.set_block_default(growth_cell, new_vein_state, UpdateFlags::ALL)
}

/// `SculkVeinBlock.hasSubstrateAccess`: a vein with a face towards a replaceable block.
pub fn has_substrate_access(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    if name(state) != SCULK_VEIN {
        return false;
    }
    Direction::ALL.into_iter().any(|direction| {
        has_face(state, direction)
            && in_static_tag(
                world.state(relative(pos, direction)),
                "minecraft:sculk_replaceable",
            )
    })
}

/// `SculkVeinBlock.onDischarged`: drop the faces towards sculk, then air or water when no
/// face is left.
pub fn on_discharged(
    world: &mut dyn BlockWorld,
    mut state: u16,
    pos: BlockPos,
    random: &mut LegacyRandom,
) {
    let _ = random;
    if name(state) != SCULK_VEIN {
        return;
    }
    for direction in Direction::ALL {
        if has_face(state, direction) && name(world.state(relative(pos, direction))) == SCULK {
            state = state::with_bool(state, state::dir_name(direction), false);
        }
    }
    if !has_any_face(state) {
        state = if state::fluid_empty(world.state(pos)) {
            plank_data::default_state!("minecraft:air").unwrap_or(0)
        } else {
            plank_data::default_state!("minecraft:water").unwrap_or(0)
        };
    }
    world.set_block_default(pos, state, UpdateFlags::ALL);
}

/// The sound of a spread (`SoundEvents.SCULK_BLOCK_SPREAD`).
fn play_spread_sound(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(sound) = sound_id("minecraft:block.sculk.spread") else {
        return;
    };
    world.context().events.push(WorldEvent::Sound {
        sound,
        source: SoundSource::Blocks,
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

/// `SculkVeinBlock.SculkVeinSpreaderConfig`'s spread with the full order, over the level
/// random the caller has.
pub fn vein_spread_all(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    post_process: bool,
) -> usize {
    MultifaceSpreader::VEIN.spread_all(world, state, pos, post_process)
}

/// The same-position spreader's spread (`getSameSpaceSpreader`).
pub fn same_space_spread_all(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    post_process: bool,
) -> usize {
    MultifaceSpreader::SAME_SPACE.spread_all(world, state, pos, post_process)
}

/// `SculkVeinBlock`'s [`SculkBehaviour`].
pub struct SculkVeinBehaviour;

impl SculkBehaviour for SculkVeinBehaviour {
    fn attempt_use_charge(
        &self,
        cursor: &super::ChargeCursor,
        world: &mut dyn BlockWorld,
        _origin: BlockPos,
        random: &mut LegacyRandom,
        spreader: &super::SculkSpreader,
        spread_veins: bool,
    ) -> i32 {
        if spread_veins && attempt_place_sculk(spreader, world, cursor.pos, random) {
            return cursor.charge - 1;
        }
        if random.next_int_bounded(spreader.charge_decay_rate) == 0 {
            // `Mth.floor(charge * 0.5F)`: the charge is positive here, so half of it rounds
            // down exactly like the float.
            cursor.charge.div_euclid(2)
        } else {
            cursor.charge
        }
    }

    fn on_discharged(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        random: &mut LegacyRandom,
    ) {
        on_discharged(world, state, pos, random);
    }
}

/// Turns the support behind one vein face into sculk: writes the block, pushes entities
/// up, plays the spread sound, spreads veins from the new block, then discharges the
/// neighbouring veins on every side except the way back to the growing vein.
fn convert_support_to_sculk(
    world: &mut dyn BlockWorld,
    support_cell: BlockPos,
    support_state: u16,
    toward_support: Direction,
    is_world_gen: bool,
    random: &mut LegacyRandom,
) {
    let fresh_sculk = plank_data::default_state!(SCULK).unwrap_or(0);
    world.set_block_default(support_cell, fresh_sculk, UpdateFlags::ALL);
    crate::entity::push_up::push_entities_up(world, support_state, fresh_sculk, support_cell);
    play_spread_sound(world, support_cell);
    let _ = MultifaceSpreader::VEIN.spread_all(world, fresh_sculk, support_cell, is_world_gen);
    for side in Direction::ALL {
        if side == toward_support.opposite() {
            continue;
        }
        let beside_cell = relative(support_cell, side);
        let beside_state = world.state(beside_cell);
        if name(beside_state) == SCULK_VEIN {
            on_discharged(world, beside_state, beside_cell, random);
        }
    }
}

/// `SculkVeinBlock.attemptPlaceSculk`: turns a support of one of the vein's faces into sculk.
fn attempt_place_sculk(
    growth_rules: &super::SculkSpreader,
    world: &mut dyn BlockWorld,
    vein_cell: BlockPos,
    random: &mut LegacyRandom,
) -> bool {
    // The vein's faces are read once; the face order is shuffled up front and
    // the first faced support that may be replaced is converted, after which
    // the charge step is done.
    let vein_at_cell = world.state(vein_cell);
    let reading_world = world.as_dyn();
    let faced_support = |face: Direction| {
        if !has_face(vein_at_cell, face) {
            return None;
        }
        let cell_behind_face = relative(vein_cell, face);
        let state_behind_face = reading_world.state(cell_behind_face);
        if !super::spreader::is_replaceable(state_behind_face, growth_rules) {
            return None;
        }
        Some((cell_behind_face, state_behind_face, face))
    };
    for face in shuffled(&Direction::ALL, random) {
        if let Some((cell_behind_face, state_behind_face, toward_support)) = faced_support(face) {
            convert_support_to_sculk(
                world,
                cell_behind_face,
                state_behind_face,
                toward_support,
                growth_rules.is_world_generation,
                random,
            );
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn vein_with(properties: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block("minecraft:sculk_vein")
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    #[test]
    fn spread_types_derive_positions_like_vanilla() {
        let pos = p(10, 20, 30);
        assert_eq!(
            SpreadType::SamePosition.spread_pos(pos, Direction::Up, Direction::North),
            SpreadPos {
                pos,
                face: Direction::Up
            }
        );
        assert_eq!(
            SpreadType::SamePlane.spread_pos(pos, Direction::Up, Direction::North),
            SpreadPos {
                pos: p(10, 21, 30),
                face: Direction::North
            }
        );
        assert_eq!(
            SpreadType::WrapAround.spread_pos(pos, Direction::Up, Direction::North),
            SpreadPos {
                pos: p(10, 21, 29),
                face: Direction::Down
            }
        );
    }

    #[test]
    fn vein_spreads_onto_supported_neighbours() {
        let mut world = MemoryWorld::new();
        for x in -1..=1 {
            for z in -1..=1 {
                world.put(p(x, 0, z), s("stone"));
            }
        }
        let vein = vein_with(&[("down", "true")]);
        world.put(p(0, 1, 0), vein);
        let placed = vein_spread_all(&mut world, vein, p(0, 1, 0), false);
        assert!(placed > 0);
        assert_eq!(world.state(p(0, 1, -1)), vein_with(&[("down", "true")]));
        assert_eq!(world.state(p(1, 1, 0)), vein_with(&[("down", "true")]));
    }

    #[test]
    fn has_substrate_access_reads_the_faces() {
        let mut world = MemoryWorld::new();
        let vein = vein_with(&[("up", "true")]);
        world.put(p(0, 0, 0), vein);
        world.put(p(0, 1, 0), s("stone")); // stone is in sculk_replaceable
        assert!(has_substrate_access(&world, vein, p(0, 0, 0)));
        world.put(p(0, 1, 0), s("glass"));
        assert!(!has_substrate_access(&world, vein, p(0, 0, 0)));
    }

    #[test]
    fn discharged_drops_faces_towards_sculk() {
        let mut world = MemoryWorld::new();
        let base = vein_with(&[("up", "true"), ("north", "true")]);
        world.put(p(0, 0, 0), base);
        world.put(p(0, 1, 0), s("sculk"));
        let mut random = LegacyRandom::new(0);
        on_discharged(&mut world, base, p(0, 0, 0), &mut random);
        // The up face was towards sculk: dropped; north stays.
        assert_eq!(world.state(p(0, 0, 0)), vein_with(&[("north", "true")]));
    }

    #[test]
    fn a_charged_vein_converts_its_support_to_sculk() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 0), s("stone"));
        let vein = vein_with(&[("down", "true")]);
        world.put(p(0, 1, 0), vein);
        let spreader = crate::blocks::sculk::SculkSpreader::level();
        let cursor = crate::blocks::sculk::ChargeCursor::new(p(0, 1, 0), 100);
        let mut random = LegacyRandom::new(1);
        let charge = SculkVeinBehaviour.attempt_use_charge(
            &cursor,
            &mut world,
            p(0, 1, 0),
            &mut random,
            &spreader,
            true,
        );
        // One charge for the placed sculk.
        assert_eq!(charge, 99);
        assert_eq!(world.state(p(0, 0, 0)), s("sculk"));
    }

    #[test]
    fn a_charged_vein_converts_the_first_shuffled_support_it_has_a_face_for() {
        // Direction::ALL shuffled with seed 42 starts Up, Down, West, ... (the
        // shuffle itself is pinned in the spreader tests), so the up support is
        // the first faced support converted and the charge is spent exactly once.
        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 0), s("stone"));
        world.put(p(0, 2, 0), s("stone"));
        let vein = vein_with(&[("up", "true"), ("down", "true")]);
        world.put(p(0, 1, 0), vein);
        let spreader = crate::blocks::sculk::SculkSpreader::level();
        let cursor = crate::blocks::sculk::ChargeCursor::new(p(0, 1, 0), 100);
        let mut random = LegacyRandom::new(42);
        let charge = SculkVeinBehaviour.attempt_use_charge(
            &cursor,
            &mut world,
            p(0, 1, 0),
            &mut random,
            &spreader,
            true,
        );
        assert_eq!(charge, 99);
        assert_eq!(world.state(p(0, 2, 0)), s("sculk"));
        assert_eq!(world.state(p(0, 0, 0)), s("stone"));
    }

    #[test]
    fn placement_validity_rejects_an_existing_face_before_the_support_test() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 1, 0), s("stone"));
        let pos = p(0, 0, 0);
        // The block behind the placement (above, for an up face) supports the face.
        assert!(is_valid_state_for_placement(
            &world,
            s("air"),
            pos,
            Direction::Up
        ));
        // A vein that already has that face is rejected even though it attaches.
        let faced = vein_with(&[("up", "true")]);
        assert!(!is_valid_state_for_placement(
            &world,
            faced,
            pos,
            Direction::Up
        ));
        // Support is looked for in the placement direction only: a floor below,
        // with air above, does not count for an up face.
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        assert!(!is_valid_state_for_placement(
            &world,
            s("air"),
            pos,
            Direction::Up
        ));
    }

    #[test]
    fn spread_search_rejects_same_axis_and_an_invalid_source_first() {
        let mut world = MemoryWorld::new();
        for x in -1..=1 {
            for z in -1..=1 {
                world.put(p(x, 0, z), s("stone"));
            }
        }
        let pos = p(0, 1, 0);
        let vein = vein_with(&[("north", "true")]);
        world.put(pos, vein);
        let spreader = MultifaceSpreader::VEIN;
        // Same axis as the starting face: never.
        assert_eq!(
            spreader.get_spread_from_face_toward_direction(
                &world,
                vein,
                pos,
                Direction::North,
                Direction::South
            ),
            None
        );
        // The source has neither the starting face nor is another block: invalid,
        // even though spreading down onto the floor would otherwise land.
        assert_eq!(
            spreader.get_spread_from_face_toward_direction(
                &world,
                vein,
                pos,
                Direction::East,
                Direction::Down
            ),
            None
        );
        // A valid source: the first viable spread type in stored order wins, here
        // the same position with a down face onto the floor.
        assert_eq!(
            spreader.get_spread_from_face_toward_direction(
                &world,
                vein,
                pos,
                Direction::North,
                Direction::Down
            ),
            Some(SpreadPos {
                pos,
                face: Direction::Down
            })
        );
    }

    #[test]
    fn regrow_keeps_only_attaching_faces_and_refuses_when_none_do() {
        let mut world = MemoryWorld::new();
        for x in -1..=1 {
            for z in -1..=1 {
                world.put(p(x, 0, z), s("stone"));
            }
        }
        let pos = p(0, 1, 0);
        // Down attaches to the floor, up does not (air above).
        let faces = super::super::FaceSet::of([Direction::Down, Direction::Up]);
        assert!(regrow(&mut world, pos, s("air"), faces));
        assert_eq!(world.state(pos), vein_with(&[("down", "true")]));
        // Nothing attaches: refused, nothing placed.
        world.put(pos, s("air"));
        let faces = super::super::FaceSet::of([Direction::Up]);
        assert!(!regrow(&mut world, pos, s("air"), faces));
        assert_eq!(world.state(pos), s("air"));
        // A fluid where the vein regrows marks it waterlogged.
        assert!(regrow(
            &mut world,
            pos,
            s("water"),
            super::super::FaceSet::of([Direction::Down])
        ));
        assert_eq!(
            world.state(pos),
            vein_with(&[("down", "true"), ("waterlogged", "true")])
        );
    }
}
