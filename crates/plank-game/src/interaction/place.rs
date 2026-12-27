//! Block placement with capture and replay of the changes (D13, BI §1.7, §3.2).
//!
//! `BlockItem.place`, as Paper runs it from `ItemStack.useOn`:
//!
//! 1. the placement context decides the target; the item's block gives its state
//!    (`getStateForPlacement`; standing/wall items try both blocks along the look
//!    directions; game-master blocks need a creative op); the state must survive and its
//!    collision shape must not hit a player;
//! 2. while the item is used, block writes are **captured**: the chunk is written, but no
//!    client update, neighbour update or shape update happens, and `onPlace` only runs for
//!    block-entity blocks. A position keeps the old state and flags of its first write.
//!    Two-high items first clear the block above (water or air, flags 27); the item's
//!    `block_state` and block entity components are applied; `setPlacedBy` writes the other
//!    half of doors, beds and plants, then runs the block's
//!    [`BlockBehaviour::set_placed_by`](crate::blocks::BlockBehaviour::set_placed_by) hook
//!    (diodes, pistons);
//! 3. then each captured position is **replayed** in capture order: `onPlace` (moved by
//!    piston) for blocks without a block entity, then, when the position still holds the
//!    state read before `onPlace`, `notifyAndUpdatePhysics` with the captured flags (client
//!    update, neighbour updates, shape updates);
//! 4. a sign whose front is still empty opens the editor for the placer;
//! 5. the place sound plays at the centre of the **clicked** block (Paper), for everyone but
//!    the placer; the stack shrinks unless the placer has infinite materials.
//!
//! Outside `ItemStack.useOn` (lily pads and frogspawn used on the water in view) nothing is
//! captured and no place sound plays: Paper moved `BlockItem.place`'s sound to the capture's
//! replay and keeps it in `place` only for placements without a player (dispensers).
//!
//! The `block.place` hook (ADR 0022, Paper's `BlockPlaceEvent` and `BlockMultiPlaceEvent`)
//! is asked between steps 2 and 3, on the `ItemStack.useOn` path only: a cancel reverts every
//! captured position in capture order with [`REVERT_PLACE_FLAGS`] (plus `SKIP_POI`: no POI was
//! registered by the capture), keeps the stack, resends the held slot and fails the use; no
//! replay, sign editor or sound follows. Without plugins nothing is ever reverted.

use plank_data::physics;
use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};
use plank_types::BlockPos;

use super::place_context::{Hand, Hit, PlaceContext, Placer};
use super::rules::{can_use_game_master_blocks, is_game_master_block, within_world_border};
use super::use_on::{InteractionResult, SwingSource, UseReply};
use crate::blocks::families::state::{self, same_block};
use crate::blocks::families::{self, Family, attach, block_entity, double, family};
use crate::blocks::{self, sign};
use crate::entity::EntityRef;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, block_id, notify_neighbors, relative, updater};

/// Flags of `BlockItem.placeBlock` (`UPDATE_ALL_IMMEDIATE`).
pub const PLACE_FLAGS: UpdateFlags = UpdateFlags::ALL_IMMEDIATE;
/// Flags of `BedItem.placeBlock` (clients, immediate, known shape).
pub const BED_FLAGS: UpdateFlags = UpdateFlags(26);
/// Flags of `DoubleHighBlockItem` clearing the block above (all, immediate, known shape).
pub const CLEAR_ABOVE_FLAGS: UpdateFlags = UpdateFlags(27);
/// The flags of Paper's `CraftBlockState.revertPlace`: clients, known shape, no drops, no
/// `onPlace`, no block-entity side effects.
pub const REVERT_PLACE_FLAGS: UpdateFlags = UpdateFlags(818);

/// The block writes made while an item is used, in first-write order.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Capture {
    /// `(position, state before the first write, flags of the first write)`.
    pub entries: Vec<(BlockPos, u16, UpdateFlags)>,
    /// When false, writes are not captured but applied with their flags at once (vanilla,
    /// and placements that do not run through `ItemStack.useOn`).
    pub capturing: bool,
}

impl Capture {
    /// A capture that records writes (Paper's `captureBlockStates`).
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            capturing: true,
        }
    }

    /// No capture: writes apply immediately.
    pub fn immediate() -> Self {
        Self {
            entries: Vec::new(),
            capturing: false,
        }
    }

    /// `Level.setBlock` under capture: the chunk write with its block entity work, but no
    /// notification; `onPlace` only for block-entity blocks. Returns whether the state was
    /// written.
    pub fn set_block(
        &mut self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        new_state: u16,
        flags: UpdateFlags,
    ) -> bool {
        if !self.capturing {
            return world.set_block(pos, new_state, flags, UPDATE_LIMIT);
        }
        let old = world.state(pos);
        let mut write_flags = UpdateFlags::KNOWN_SHAPE;
        if !blocks::has_block_entity(new_state) {
            write_flags |= UpdateFlags::SKIP_ON_PLACE;
        }
        let written = crate::world::set_block(world, pos, new_state, write_flags, UPDATE_LIMIT);
        if written && !self.entries.iter().any(|(p, _, _)| *p == pos) {
            self.entries.push((pos, old, flags));
        }
        written
    }

    /// The replay: `onPlace` (moved by piston) for blocks without a block entity, then
    /// `notifyAndUpdatePhysics` with the captured flags, position by position. Paper notifies
    /// only while the world still holds the state read before `onPlace`: a block whose
    /// `onPlace` rewrote itself (a rail that curves, a sponge that soaks up water) skips the
    /// placement's client, neighbour and shape updates, its own write having sent them.
    pub fn replay(&mut self, world: &mut dyn BlockWorld) {
        for (pos, old, flags) in std::mem::take(&mut self.entries) {
            let placed = world.state(pos);
            if !blocks::has_block_entity(placed) {
                world.behaviour().on_place(world, placed, pos, old, true);
            }
            if world.state(pos) == placed {
                notify_and_update_physics(world, pos, old, flags, UPDATE_LIMIT);
            }
        }
    }
}

/// `Level.notifyAndUpdatePhysics` for a block that changed from `old` to its current state.
pub fn notify_and_update_physics(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    old: u16,
    flags: UpdateFlags,
    limit: i32,
) {
    let current = world.state(pos);
    if flags.contains(UpdateFlags::CLIENTS) {
        world.block_changed(pos);
    }
    if flags.contains(UpdateFlags::NEIGHBORS) {
        notify_neighbors(world, pos, old, current);
    }
    if !flags.contains(UpdateFlags::KNOWN_SHAPE) && limit > 0 {
        let neighbour_flags = flags.without(UpdateFlags::SUPPRESS_DROPS | UpdateFlags::NEIGHBORS);
        let behaviour = world.behaviour();
        behaviour.update_indirect_neighbour_shapes(world, old, pos, neighbour_flags, limit - 1);
        blocks::shape_update::update_neighbour_shapes(
            world,
            current,
            pos,
            neighbour_flags,
            limit - 1,
        );
        behaviour.update_indirect_neighbour_shapes(world, current, pos, neighbour_flags, limit - 1);
    }
    world.context().events.poi_changed(pos.section());
}

/// The default state of the block a block item places (`BlockItem.getBlock()`), `None` for
/// items that place nothing.
pub fn block_of_item(stack: &ItemStack) -> Option<u16> {
    if stack.is_empty() {
        return None;
    }
    let info = plank_data::items::item(stack.item().raw())?;
    let block = plank_data::blocks::BLOCKS.get(usize::from(info.block?))?;
    Some(block.default_state)
}

/// `level.isUnobstructed(state, pos)`: the state's collision shape at `pos` hits no entity
/// that blocks building.
pub fn unobstructed(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    // The shape is taken with a placement context, in which scaffolding has none.
    if family(state) == Family::Scaffolding {
        return true;
    }
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    blocks::support::collision_shape(state)
        .iter()
        .all(|b| !world.obstructing(&[b[0] + x, b[1] + y, b[2] + z, b[3] + x, b[4] + y, b[5] + z]))
}

/// `BlockItem.canPlace`: the state survives and is unobstructed.
fn can_place(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    families::can_survive(world, state, pos) && unobstructed(world, state, pos)
}

/// `getPlacementState` of the item: the block's state for the context, through the item's
/// own rules (standing/wall items, game-master blocks), or `None`.
pub fn placement_state(
    world: &dyn BlockWorld,
    block: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    if is_game_master_block(block)
        && !can_use_game_master_blocks(context.placer.mode, context.placer.op_level)
    {
        return None;
    }
    if let Some((wall, attachment)) = attach::wall_variant(block) {
        let wall_state = families::state_for_placement(world, wall, context);
        let mut result = None;
        for direction in context.nearest_looking_directions() {
            if direction == attachment.opposite() {
                continue;
            }
            let candidate = if direction == attachment {
                families::state_for_placement(world, block, context)
            } else {
                wall_state
            };
            if let Some(candidate) = candidate
                && families::can_survive(world, candidate, pos)
            {
                result = Some(candidate);
                break;
            }
        }
        return result.filter(|state| unobstructed(world, *state, pos));
    }
    // `ScaffoldingBlockItem.mustSurvive` is false: a scaffolding whose distance
    // computes to 7 is still placed (its tick removes it next tick); only the
    // obstruction check applies.
    if family(block) == Family::Scaffolding {
        return families::state_for_placement(world, block, context)
            .filter(|state| unobstructed(world, *state, pos));
    }
    families::state_for_placement(world, block, context)
        .filter(|state| can_place(world, *state, pos))
}

/// `ScaffoldingBlockItem.updatePlacementContext`: the target of an item-held
/// scaffolding placement. On a scaffolding the item builds at the end of its
/// column — up from a side face, along the player's horizontal direction from the
/// top face, along the clicked face while sneaking — walking over further
/// scaffolding to the first replaceable cell; `Err(limit)` refuses (with the
/// build-limit height when the walk left the world above the top).
fn scaffolding_redirect(
    world: &dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &ItemStack,
    hit: Hit,
) -> Result<Hit, Option<i32>> {
    use crate::blocks::families::tier2_scaffolding;
    let is_scaffolding = |state: u16| state::name(state) == "minecraft:scaffolding";
    let initial = PlaceContext::new(world, placer, hand, stack, hit);
    let clicked = initial.clicked_pos();
    if !is_scaffolding(world.state(clicked)) {
        if tier2_scaffolding::distance(world, clicked) == 7 {
            return Err(None);
        }
        return Ok(hit);
    }
    let direction = if placer.secondary_use {
        if hit.inside {
            hit.face.opposite()
        } else {
            hit.face
        }
    } else if hit.face == Direction::Up {
        placer.direction()
    } else {
        Direction::Up
    };
    let mut placement_pos = relative(clicked, direction);
    let mut horizontal_distance = 0;
    while horizontal_distance < 7 {
        if !world.in_world_bounds(placement_pos) {
            let max_y = world.min_y() + world.height() - 1;
            return Err(if placement_pos.y > max_y {
                Some(max_y)
            } else {
                None
            });
        }
        let state = world.state(placement_pos);
        if !is_scaffolding(state) {
            let next = relative(placement_pos, direction);
            let candidate_hit = Hit {
                pos: placement_pos,
                face: direction,
                location: plank_types::Vec3::new(
                    f64::from(placement_pos.x) + 0.5 + f64::from(next.x - placement_pos.x) * 0.5,
                    f64::from(placement_pos.y) + 0.5 + f64::from(next.y - placement_pos.y) * 0.5,
                    f64::from(placement_pos.z) + 0.5 + f64::from(next.z - placement_pos.z) * 0.5,
                ),
                inside: false,
            };
            let candidate = PlaceContext::new(world, placer, hand, stack, candidate_hit);
            if families::can_be_replaced(world, state, &candidate) {
                return Ok(candidate_hit);
            }
            return Err(None);
        }
        placement_pos = relative(placement_pos, direction);
        if matches!(
            direction,
            Direction::North | Direction::South | Direction::East | Direction::West
        ) {
            horizontal_distance += 1;
        }
    }
    Err(None)
}

/// `placeBlock`'s flags for `state` at `pos`: two-high items first clear the block
/// above (water or air, flags 27); beds keep their own.
fn place_flags(
    world: &mut dyn BlockWorld,
    capture: &mut Capture,
    state: u16,
    pos: BlockPos,
) -> UpdateFlags {
    match family(state) {
        Family::Door | Family::DoublePlant | Family::SmallDripleaf => {
            let above = relative(pos, Direction::Up);
            // `LevelReader.isWaterAt`: any water fluid, flowing or waterlogged included.
            let cleared = if state::is_water(world.state(above)) {
                state::default_of("minecraft:water").unwrap_or(0)
            } else {
                0
            };
            capture.set_block(world, above, cleared, CLEAR_ABOVE_FLAGS);
            PLACE_FLAGS
        }
        Family::Bed => BED_FLAGS,
        _ => PLACE_FLAGS,
    }
}

/// A refused placement (with the build-limit reply when the walk left the world
/// above the top).
fn failed_placement(limit: Option<i32>) -> Placed {
    Placed {
        result: InteractionResult::Fail,
        replies: limit
            .map(|limit| UseReply::TooHigh { limit })
            .into_iter()
            .collect(),
        refused: false,
    }
}

/// What one placement did.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    /// The result (`SUCCESS` with a client swing, `FAIL`, or `PASS` for a non-block item).
    pub result: InteractionResult,
    /// Replies for the placer (the sign editor).
    pub replies: Vec<UseReply>,
    /// The block was placed by the block rules and refused afterwards by `block.place`
    /// (Paper asks its event once `useOn` has succeeded).
    pub refused: bool,
}

impl Placed {
    const fn of(result: InteractionResult) -> Self {
        Self {
            result,
            replies: Vec::new(),
            refused: false,
        }
    }
}

/// `BlockItem.place` (see the module documentation). `stack` is the stack in `hand`; it
/// shrinks by one unless the placer has infinite materials. With `capturing` (the
/// `ItemStack.useOn` path) Paper's capture and replay apply and the sound plays at the
/// clicked block; without it the writes apply at once and no sound plays (Paper).
pub fn place_block_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &mut ItemStack,
    hit: Hit,
    signs: &mut sign::SignEditors,
    capturing: bool,
) -> Placed {
    let Some(block) = block_of_item(stack) else {
        return Placed::of(InteractionResult::Pass);
    };
    let held = stack.clone();
    // `BlockItem.useOn` asks the item first (`updatePlacementContext`): a scaffolding
    // item builds at the end of the clicked column, or fails when the walk ends.
    let hit = if family(block) == Family::Scaffolding {
        match scaffolding_redirect(world.as_dyn(), placer, hand, &held, hit) {
            Ok(hit) => hit,
            Err(limit) => return failed_placement(limit),
        }
    } else {
        hit
    };
    let context = PlaceContext::new(world.as_dyn(), placer, hand, &held, hit);
    if !context.can_place(world.as_dyn()) {
        return Placed::of(InteractionResult::Fail);
    }
    let Some(state) = placement_state(world.as_dyn(), block, &context) else {
        return Placed::of(InteractionResult::Fail);
    };
    let pos = context.clicked_pos();
    let mut capture = if capturing {
        Capture::new()
    } else {
        Capture::immediate()
    };

    // `placeBlock`.
    let flags = place_flags(world, &mut capture, state, pos);
    if !capture.set_block(world, pos, state, flags) {
        return Placed::of(InteractionResult::Fail);
    }

    let mut data_applied = false;
    let placed = world.state(pos);
    if same_block(placed, state) {
        let placed = apply_block_state_component(world, &mut capture, pos, placed, &held);
        data_applied = apply_block_entity_components(world, pos, &held, placer);
        set_placed_by(world, &mut capture, pos, placed, placer, &held);
    }

    // ADR 0022: `block.place`, on the captured writes.
    let refused = capturing
        && (place_cancelled(world.as_dyn(), placer, hand, hit.pos, &capture)
            || builds_outside_border(world.as_dyn(), &capture));
    if refused {
        for (pos, old, _) in std::mem::take(&mut capture.entries) {
            world.set_block_default(pos, old, REVERT_PLACE_FLAGS | UpdateFlags::SKIP_POI);
        }
        return Placed {
            result: InteractionResult::Fail,
            replies: vec![UseReply::ResyncHeldSlot { hand, all: false }],
            refused: true,
        };
    }

    let observed: Vec<BlockPos> = if capturing && world.context_ref().hooks.observes() {
        capture.entries.iter().map(|(pos, _, _)| *pos).collect()
    } else {
        Vec::new()
    };
    capture.replay(world);
    if !observed.is_empty() {
        let player = placer.player();
        let placed = capture_states(world.as_dyn(), &observed);
        world
            .context()
            .observe(|| crate::hooks::Observed::BlockPlaced { player, placed });
    }

    let mut replies = Vec::new();
    let placed = world.state(pos);
    // `CriteriaTriggers.PLACED_BLOCK.trigger(player, pos, stack)`.
    world
        .context()
        .award
        .placed_block(placer.entity_id, pos, placed);
    if sign::is_sign(placed) && !data_applied {
        let front_empty = world
            .block_entity(pos)
            .is_none_or(|entity| !sign::has_message(&sign::text(&entity.nbt, true)));
        if front_empty {
            signs.allow(pos, placer.uuid);
            replies.push(UseReply::OpenSignEditor { pos, front: true });
        }
    }

    if capturing {
        play_place_sound(world, placed, hit.pos, placer.entity_id);
    }
    world.post_game_event(
        GameEvent::BLOCK_PLACE,
        block_center(pos),
        &GameEventContext::of_entity_and_state(EntityRef::Player(placer.entity_id), placed),
    );
    if !placer.infinite_materials() {
        stack.shrink(1);
    }
    Placed {
        result: InteractionResult::Success(SwingSource::Client),
        replies,
        refused: false,
    }
}

/// The `canBuild` of Paper's place event as far as the world border goes: one of the written
/// cells is outside it. (A powder snow bucket has its event inside `BlockItem.place`, to the
/// same effect.)
fn builds_outside_border(world: &dyn BlockWorld, capture: &Capture) -> bool {
    let border = world.world_border();
    let outside = |(pos, _, _): &(BlockPos, u16, UpdateFlags)| !within_world_border(&border, *pos);
    capture.entries.iter().any(outside)
}

/// Asks the `block.place` hook about the captured writes (ADR 0022).
fn place_cancelled(
    world: &dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    against: BlockPos,
    capture: &Capture,
) -> bool {
    let context = world.context_ref();
    let positions: Vec<BlockPos> = capture.entries.iter().map(|(pos, _, _)| *pos).collect();
    context
        .hooks
        .ask(|hooks| {
            let event = crate::hooks::BlockPlace {
                player: placer.player(),
                against,
                placed: capture_states(world, &positions),
                main_hand: hand == Hand::Main,
            };
            hooks.block_place(context.hook_scope(), &event)
        })
        .is_cancelled()
}

/// The current states of `positions`.
fn capture_states(world: &dyn BlockWorld, positions: &[BlockPos]) -> Vec<(BlockPos, u16)> {
    positions
        .iter()
        .map(|pos| (*pos, world.state(*pos)))
        .collect()
}

/// The place sound of `state` (`SoundType.getPlaceSound`, volume `(v + 1) / 2`, pitch
/// `p × 0.8`) at the centre of `at`, for everyone but the placer.
pub fn play_place_sound(world: &mut dyn BlockWorld, state: u16, at: BlockPos, placer: i32) {
    let Some(sound) = physics::state(state).map(physics::StatePhysics::sound_type) else {
        return;
    };
    // 26.4's block sound sets have optional events: a missing place event plays nothing.
    let Some(place) = sound.place_event() else {
        return;
    };
    world.context().events.push(WorldEvent::Sound {
        sound: place,
        source: SoundSource::Blocks,
        pos: [
            f64::from(at.x) + 0.5,
            f64::from(at.y) + 0.5,
            f64::from(at.z) + 0.5,
        ],
        volume: f32::midpoint(sound.volume, 1.0),
        pitch: sound.pitch * 0.8,
        except: Some(placer),
    });
}

/// `BlockItem.updateBlockStateFromTag`: the stack's `block_state` properties applied to the
/// placed state (`setBlock(pos, state, 2)` when they change it).
fn apply_block_state_component(
    world: &mut dyn BlockWorld,
    capture: &mut Capture,
    pos: BlockPos,
    placed: u16,
    stack: &ItemStack,
) -> u16 {
    let Some(ComponentValue::BlockState(properties)) = stack.get(ComponentType::BLOCK_STATE) else {
        return placed;
    };
    let mut state = placed;
    for (name, value) in &properties.properties {
        state = state::with(state, name, value);
    }
    if state != placed {
        capture.set_block(world, pos, state, UpdateFlags::CLIENTS);
    }
    state
}

/// `updateCustomBlockEntityTag` and `applyComponentsFromItemStack` on the placed block's
/// block entity (which `set_block` created with its default fields). Returns whether
/// `block_entity_data` was applied.
fn apply_block_entity_components(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    stack: &ItemStack,
    placer: &Placer,
) -> bool {
    let may_set_op_data = can_use_game_master_blocks(placer.mode, placer.op_level);
    let Some(entity) = world.block_entity_mut(pos) else {
        return false;
    };
    let applied = block_entity::apply_block_entity_data(entity, stack, may_set_op_data);
    block_entity::apply_components(entity, stack);
    applied
}

/// `setPlacedBy`: doors and two-high plants write their upper half, beds their head (then
/// the foot's neighbours are updated at once, like vanilla's bed); every other block runs its
/// [`BlockBehaviour::set_placed_by`](crate::blocks::BlockBehaviour::set_placed_by) hook, whose
/// writes (none in M9: diodes schedule ticks, pistons queue block events) are not captured.
fn set_placed_by(
    world: &mut dyn BlockWorld,
    capture: &mut Capture,
    pos: BlockPos,
    state: u16,
    placer: &Placer,
    held: &ItemStack,
) {
    let Some((other, other_state)) = double::other_half(world.as_dyn(), state, pos) else {
        world
            .behaviour()
            .set_placed_by(world, state, pos, Some(placer), Some(held));
        return;
    };
    capture.set_block(world, other, other_state, UpdateFlags::ALL);
    if family(state) == Family::Bed {
        updater::update_neighbors_at(world, pos, block_id(0), None);
        blocks::shape_update::update_neighbour_shapes(
            world,
            state,
            pos,
            UpdateFlags::ALL,
            UPDATE_LIMIT,
        );
    }
}
