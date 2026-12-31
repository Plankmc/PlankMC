//! Copper golem statues (M11d CG): the `useItemOn` of the statue blocks.
//!
//! **Pose cycling** ([`use_item_on`]): a non-empty item that is not an axe (and, on a
//! weathering statue, not honeycomb) plays `entity.copper_golem_become_statue` at the block
//! and moves the pose to the next one (standing, sitting, running, star; the last wraps to
//! the first), and posts `block_change` with the player. An empty hand does nothing.
//!
//! **Back to a golem** (`remove_statue`): an axe on the *unaffected* weathering statue
//! spawns the copper golem again: at the block centre (y at the block's bottom), facing the
//! statue's facing, its head and body yaw set, the custom name the statue kept, the spawn
//! sound; the block is removed without drops and the axe takes one damage. An axe on any
//! other statue is left to the copper waxing and scraping (the axe item's transformer).

use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use crate::entity::EntityRef;
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::world::BlockWorld;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// The statue poses, in order.
pub const POSES: [&str; 4] = ["standing", "sitting", "running", "star"];

/// The copper golem statue block (weathering, waxed or plain).
pub fn is_statue(state: u16) -> bool {
    plank_data::blocks::block_of_state(state)
        .is_some_and(|block| block.name.ends_with("copper_golem_statue"))
}

/// `CopperGolemStatueBlock.useItemOn` (and its weathering subclass): `Some` when handled,
/// `None` when the click passes (an axe, honeycomb, an empty hand or something else in the
/// hand).
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    if !is_statue(state) || stack.is_empty() {
        return None;
    }
    let pos = hit.pos;
    let name = stack.item().name();
    let is_axe = crate::entity::mob::kinds::cow::item_tagged(stack.item(), "minecraft:axes");
    let weathering = crate::blocks::weathering::age(state);
    if is_axe {
        // Only the unaffected weathering statue gives the golem back; the other stages
        // are scraped or un-waxed by the axe item.
        if weathering == Some(0) && world.block_entity(pos).is_some() {
            remove_statue(world, context, hand, stack, state, pos);
            return Some(UseOutcome::of(InteractionResult::Success(
                SwingSource::Client,
            )));
        }
        return None;
    }
    if name == "minecraft:honeycomb" && weathering.is_some() {
        return None;
    }
    // The pose cycles with the become-statue sound.
    crate::blocks::families::tier2_tools::play_sound_except(
        world,
        pos,
        "minecraft:entity.copper_golem_become_statue",
        context.placer.entity_id,
    );
    let current = plank_data::blocks::property_of(state, "copper_golem_pose").unwrap_or("standing");
    let index = POSES.iter().position(|pose| *pose == current).unwrap_or(0);
    let next = POSES[(index + 1) % POSES.len()];
    if let Some(block) = plank_data::blocks::block_of_state(state)
        && let Some(new_state) = block.state_with(&[("copper_golem_pose", next)])
    {
        world.set_block(pos, new_state, UpdateFlags::ALL, UPDATE_LIMIT);
    }
    world.post_game_event(
        GameEvent::BLOCK_CHANGE,
        block_center(pos),
        &GameEventContext::of(EntityRef::Player(context.placer.entity_id)),
    );
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `CopperGolemStatueBlockEntity.removeStatue`: the golem back at the block, the block
/// removed, the axe damaged.
fn remove_statue(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    pos: BlockPos,
) {
    let Some(type_id) = crate::entity::types::type_id("minecraft:copper_golem") else {
        return;
    };
    let at = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    let yaw = match plank_data::blocks::property_of(state, "facing") {
        Some(name) => crate::blocks::families::state::dir_from_name(name)
            .map_or(0.0, crate::blocks::families::state::to_y_rot),
        None => 0.0,
    };
    // The name is an item component of the statue's block entity; `CustomName` is where
    // worlds Plank saved before have it.
    let custom_name = world.block_entity(pos).and_then(|entity| {
        entity
            .nbt
            .compound("components")
            .and_then(|components| components.get("minecraft:custom_name"))
            .or_else(|| entity.nbt.get("CustomName"))
            .cloned()
    });
    let mut golem = crate::entity::mob::spawn::create(world, type_id, at);
    golem.base.yaw = yaw;
    golem.base.old_yaw = yaw;
    golem.base.pitch = 0.0;
    golem.base.custom_name = custom_name;
    crate::entity::data::sync_loaded_name(&mut golem.base);
    if let crate::entity::EntityKind::Mob(mob) = &mut golem.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
    }
    crate::entity::mob::spawn::sync_data(&mut golem);
    let id = crate::entity::mob::spawn::add_mob(world, golem, crate::hooks::SpawnReason::Default);
    // The block goes without drops.
    let air = plank_data::default_state!("minecraft:air").unwrap_or(0);
    world.set_block(pos, air, UpdateFlags::ALL, UPDATE_LIMIT);
    let mut replies = Vec::new();
    crate::blocks::families::tier2_tools::hurt_held_item(
        stack,
        1,
        context.placer,
        hand,
        context.random,
        &mut replies,
    );
    if let Some(id) = id {
        crate::entity::mob::kinds::copper_golem::queue_spawn_sound(world, id);
    }
}
