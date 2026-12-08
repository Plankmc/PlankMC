//! The infested effect's hurt hook (M11c1 SP, `InfestedMobEffect.onMobHurt`): on every hurt
//! of the affected entity, a 10% chance (`nextFloat <= 0.1` of the entity's random) to let one
//! or two silverfish out of it.
//!
//! Each silverfish (reason `POTION_EFFECT`, not finalized) starts at the entity's position at
//! half its height, with a random yaw from the level random, a motion of the look direction
//! times (0.3, 0.45, 0.3) turned about the vertical by a random angle in `[-pi/2, pi/2]`, and
//! plays its hurt sound.

use plank_types::Vec3;

use super::MobEffectInstance;
use crate::entity::mob::{MobCtx, spawn};
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::living::LivingCtx;
use crate::loot::random::RandomSource;

/// `chanceToSpawn`.
const CHANCE: f32 = 0.1;
/// A standing player's height (a mob's is its record's).
const PLAYER_HEIGHT: f64 = 1.8;

/// `onMobHurt` of an infested `instance` on the entity of `ctx`.
pub fn on_mob_hurt(ctx: &mut dyn LivingCtx, instance: &MobEffectInstance) {
    let _ = instance;
    if ctx.world().context().entity_random.next_float() > CHANCE {
        return;
    }
    let count = ctx.world().context().entity_random.next_int(2) + 1;
    let me = ctx.entity_id();
    let height = ctx
        .world()
        .context_ref()
        .entities
        .get(me)
        .map_or(PLAYER_HEIGHT, |entity| f64::from(entity.base.height));
    let pos = ctx.position();
    let look = crate::interaction::clip::view_vector(ctx.pitch(), ctx.yaw());
    for _ in 0..count {
        spawn_silverfish(ctx.world(), pos, height, look);
    }
}

/// `InfestedMobEffect.spawnSilverfish`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's float arithmetic on a double vector"
)]
fn spawn_silverfish(world: &mut dyn crate::world::BlockWorld, pos: Vec3, height: f64, look: Vec3) {
    let Some(type_id) = crate::entity::types::type_id("minecraft:silverfish") else {
        return;
    };
    let at = Vec3::new(pos.x, pos.y + height / 2.0, pos.z);
    let mut mob = spawn::create(world, type_id, at);
    let half_pi = std::f32::consts::FRAC_PI_2;
    let angle = world.context().entity_random.next_float() * (half_pi - -half_pi) + -half_pi;
    let (x, y, z) = (
        look.x as f32 * 0.3,
        look.y as f32 * 0.3 * 1.5,
        look.z as f32 * 0.3,
    );
    let (sin, cos) = (f64::from(angle).sin() as f32, f64::from(angle).cos() as f32);
    let motion = Vec3::new(
        f64::from(x * cos + z * sin),
        f64::from(y),
        f64::from(-x * sin + z * cos),
    );
    mob.base.yaw = world.context().random.next_float() * 360.0;
    mob.base.pitch = 0.0;
    mob.base.motion = motion;
    let Some(id) = spawn::add_mob(world, mob, SpawnReason::PotionEffect) else {
        return;
    };
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    if let Some(sound) = crate::entity::mob::sounds::sound_id("minecraft:entity.silverfish.hurt") {
        cx.sound(sound, 1.0, 1.0);
    }
}
