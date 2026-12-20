//! `EnderEyeItem` (`ender_eye`): the eye thrown at a located stronghold and the eye
//! inserted into an end portal frame.
//!
//! `use` (the air use): aiming at an end portal frame passes, so the frame's own use
//! runs. Otherwise the nearest stronghold within 100 chunks is located: none answers
//! `CONSUME` and the eye stays in the hand. With one, an `eye_of_ender` spawns at
//! `(x, y + height / 2, z)` of the thrower holding a copy of the stack, signalled to the
//! feature's lower corner; the `projectile_shoot` game event fires at the eye, the eye
//! is added, `used_ender_eye` triggers with the squared horizontal distance to the
//! feature, the launch sound plays at the thrower (`0.33 + r × 0.17` pitch from the
//! level random), one eye is consumed unless the thrower has infinite materials, and
//! the used statistic is awarded. The result is a server swing (`SUCCESS_SERVER`).

use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use super::clip::{self, ClipFluid};
use super::shoot::{Archer, fresh_projectile, kind_mut, sound_at};
use super::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::entity::EntityRef;
use crate::entity::projectile::ProjectileKind;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};

/// The ender eye item's name.
pub const ITEM: &str = "minecraft:ender_eye";
/// The launch sound (`SoundEvents.ENDER_EYE_LAUNCH`, at the thrower, `NEUTRAL`).
pub const LAUNCH_SOUND: &str = "minecraft:entity.ender_eye.launch";

/// `EnderEyeItem.use` (see the module documentation); `None` for another item, or aimed
/// at an end portal frame (`PASS`).
pub(crate) fn use_in_air(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    context: &mut UseContext<'_, '_>,
    stack: &mut ItemStack,
    range: f64,
    half_height: f64,
) -> Option<UseOutcome> {
    if stack.item().name() != ITEM || stack.is_empty() {
        return None;
    }
    let (from, to) = clip::hand_ray(context.placer, range);
    if let Some(hit) = clip::clip(world.as_dyn(), from, to, ClipFluid::None)
        && crate::blocks::families::state::name(world.state(hit.pos))
            == "minecraft:end_portal_frame"
    {
        return None;
    }
    let player_pos = block_pos_of(archer.feet);
    let Some(feature) = world.find_nearest_eye_structure(player_pos) else {
        return Some(UseOutcome::of(InteractionResult::Consume));
    };
    let spawn = Vec3::new(archer.feet.x, archer.feet.y + half_height, archer.feet.z);
    let mut entity = fresh_projectile(world, "minecraft:eye_of_ender", spawn, archer.uuid)?;
    let carried = stack.copy_with_count(1);
    let ProjectileKind::EyeOfEnder(state) = kind_mut(&mut entity)? else {
        return None;
    };
    state.stack = carried;
    state.signal_to(
        spawn,
        Vec3::new(
            f64::from(feature.x),
            f64::from(feature.y),
            f64::from(feature.z),
        ),
        &mut world.context().entity_random,
    );
    // The eye is no projectile in vanilla: no owner (the spawn packet's data stays 0)
    // and no second `projectile_shoot` from a projectile tick.
    if let crate::entity::EntityKind::Projectile(projectile) = &mut entity.kind {
        projectile.common.owner = None;
        projectile.common.has_been_shot = true;
    }
    world.post_game_event(
        GameEvent::PROJECTILE_SHOOT,
        spawn,
        &GameEventContext::of(EntityRef::Player(archer.entity_id)),
    );
    crate::entity::add_fresh_entity(world, entity);
    let dx = archer.feet.x - f64::from(feature.x);
    let dz = archer.feet.z - f64::from(feature.z);
    world.context().award.trigger_facts(
        archer.entity_id,
        crate::award::trigger::USED_ENDER_EYE,
        crate::award::TriggerFacts {
            distance: Some(dx * dx + dz * dz),
            ..crate::award::TriggerFacts::default()
        },
    );
    let pitch = 0.33_f32 + context.random.next_float() * (0.5_f32 - 0.33_f32);
    sound_at(
        world,
        LAUNCH_SOUND,
        SoundSource::Neutral,
        archer.feet,
        1.0,
        pitch,
    );
    if !archer.infinite {
        stack.shrink(1);
    }
    world
        .context()
        .award
        .award(archer.entity_id, crate::stat::StatKind::Used, ITEM, 1);
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Server,
    )))
}

/// `Entity.blockPosition` of `pos`: the floored position.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's Mth.floor"
)]
fn block_pos_of(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}
