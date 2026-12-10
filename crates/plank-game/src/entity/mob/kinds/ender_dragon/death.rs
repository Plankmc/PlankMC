//! The ender dragon's death (`EnderDragon.tickDeath`): a 200-tick animation that climbs ten
//! blocks, explodes into particles, and pays its experience out in two parts (8% every five
//! ticks after 150, 20% at the end). The first kill of a fight pays 12000, later ones 500.
//!
//! The fight's bookkeeping (the exit portal, the egg, the gateways, the boss bar) is DF's;
//! this module only animates, pays and removes the dragon.
//!
//! Draws: three `E.nextFloat` per tick from 180 to 200 (the explosion particles).

use plank_types::Vec3;

use crate::entity::events::EntityEvent;
use crate::entity::{RemovalReason, mob};
use crate::world::BlockWorld;

use super::record;

/// `EnderDragon.tickDeath`'s last tick.
pub const DEATH_TICKS: i32 = 200;
/// The first tick of the explosion particles.
const PARTICLES_FROM: i32 = 180;
/// The experience of a later kill.
const XP_LATER: i32 = 500;
/// The experience of the first kill.
const XP_FIRST: i32 = 12000;

/// The dragon's own death tick, `Some` when it took over (with whether it was removed). Called
/// from the shared death tick.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's (int) of a floored float"
)]
pub fn tick_death(world: &mut dyn BlockWorld, id: i32) -> Option<bool> {
    let mut data = record::take(world, id)?;
    data.death_time += 1;
    let time = data.death_time;
    if (PARTICLES_FROM..=DEATH_TICKS).contains(&time) {
        let random = &mut world.context().entity_random;
        let _ = random.next_float();
        let _ = random.next_float();
        let _ = random.next_float();
    }
    let xp_count = if data.fight.is_some_and(|fight| !fight.previously_killed) {
        XP_FIRST
    } else {
        XP_LATER
    };
    let mob_drops = world.context_ref().rules.mob_drops;
    let pos = world
        .context_ref()
        .entities
        .get(id)
        .map_or(Vec3::ZERO, |entity| entity.base.pos);
    if time > 150 && time % 5 == 0 && mob_drops {
        #[allow(clippy::cast_precision_loss, reason = "experience counts")]
        let amount = (xp_count as f32 * 0.08).floor() as i32;
        crate::entity::orb::award(world, pos, amount);
    }
    if time == 1 {
        let silent = world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(|entity| entity.base.silent);
        if !silent {
            let block = plank_types::BlockPos::new(
                super::flight::mth_floor_double(pos.x),
                super::flight::mth_floor_double(pos.y),
                super::flight::mth_floor_double(pos.z),
            );
            world
                .context()
                .events
                .entities
                .push(EntityEvent::LevelEvent {
                    event: 1028,
                    pos: block,
                    data: 0,
                });
        }
    }
    // `move(SELF, (0, 0.1, 0))` and the parts with it.
    super::move_by(world, id, Vec3::new(0.0, 0.1, 0.0));
    super::parts::move_by(world, id, Vec3::new(0.0, 0.1, 0.0));
    if time >= DEATH_TICKS {
        if mob_drops {
            #[allow(clippy::cast_precision_loss, reason = "experience counts")]
            let amount = (xp_count as f32 * 0.2).floor() as i32;
            crate::entity::orb::award(world, pos, amount);
        }
        let entity_type = world
            .context_ref()
            .entities
            .get(id)
            .and_then(|entity| crate::entity::types::type_name(entity.base.type_id))
            .unwrap_or("");
        world
            .context()
            .observe(|| crate::hooks::Observed::EntityDied {
                entity: id,
                entity_type,
                cause: "minecraft:player_attack".to_owned(),
            });
        // The fight manager (DF) activates the exit portal, the egg and the next gateway.
        let uuid = world
            .context_ref()
            .entities
            .get(id)
            .map_or(0, |entity| entity.base.uuid);
        world
            .context()
            .end_fight_events
            .push(crate::world::EndFightEvent::DragonKilled { id, uuid });
        mob::remove_mob(world, id, RemovalReason::Killed);
        return Some(true);
    }
    record::put(world, id, data);
    Some(false)
}
