//! The ender dragon's death (`EnderDragon.tickDeath`): a 200-tick animation that climbs ten
//! blocks, explodes into particles, and pays its experience out in two parts (8% every five
//! ticks after 150, 20% at the end). The first kill of a fight pays 12000, later ones 500.
//!
//! The fight's bookkeeping (the exit portal, the egg, the gateways, the boss bar) is DF's;
//! this module only animates, pays and removes the dragon.
//!
//! Draws: three `E.nextFloat` per tick from 180 to 200 (the explosion particles).

use plank_types::Vec3;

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

/// The climb's snapshot: the experience total for this kill, whether drops pay out,
/// and where the dragon stood when the tick began.
struct ClimbFacts {
    total_xp: i32,
    drops_allowed: bool,
    dragon_at: Vec3,
}

/// The dragon's own climb tick, `Some` when it took over (with whether it was removed).
/// Called from the shared tick.
pub fn tick_death(world: &mut dyn BlockWorld, id: i32) -> Option<bool> {
    advance_final_climb(world, id)
}

/// One climb tick in phase order: spark draws, the periodic share and first-tick ring,
/// the upward move of body and parts, then the finish. The record goes back only when
/// the climb continues.
fn advance_final_climb(world: &mut dyn BlockWorld, id: i32) -> Option<bool> {
    let mut climb_record = record::take(world, id)?;
    climb_record.death_time += 1;
    let moment = climb_record.death_time;
    let facts = climb_facts(world, id, &climb_record, moment);
    settle_mid_climb(world, id, &facts, moment);
    super::move_by(world, id, Vec3::new(0.0, 0.1, 0.0));
    super::parts::move_by(world, id, Vec3::new(0.0, 0.1, 0.0));
    if moment >= DEATH_TICKS {
        finish_climb(world, id, &facts);
        return Some(true);
    }
    record::put(world, id, climb_record);
    Some(false)
}

/// The spark draws come first (three floats inside the particle window), then the
/// snapshot reads: the total depends on whether the fight already paid a first kill.
fn climb_facts(
    world: &mut dyn BlockWorld,
    id: i32,
    climb_record: &record::EnderDragonData,
    moment: i32,
) -> ClimbFacts {
    if (PARTICLES_FROM..=DEATH_TICKS).contains(&moment) {
        let stream = &mut world.context().entity_random;
        let _ = stream.next_float();
        let _ = stream.next_float();
        let _ = stream.next_float();
    }
    let total_xp = if climb_record
        .fight
        .is_some_and(|link| !link.previously_killed)
    {
        XP_FIRST
    } else {
        XP_LATER
    };
    let drops_allowed = world.context_ref().rules.mob_drops;
    let dragon_at = world
        .context_ref()
        .entities
        .get(id)
        .map_or(Vec3::ZERO, |entity| entity.base.pos);
    ClimbFacts {
        total_xp,
        drops_allowed,
        dragon_at,
    }
}

/// Mid-climb: the periodic share late in the climb, and the ring on the first tick.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "experience share floors to a count"
)]
fn settle_mid_climb(world: &mut dyn BlockWorld, id: i32, facts: &ClimbFacts, moment: i32) {
    if moment > 150 && moment % 5 == 0 && facts.drops_allowed {
        let share = (facts.total_xp as f32 * 0.08).floor() as i32;
        crate::entity::orb::award(world, facts.dragon_at, share);
    }
    if moment == 1 {
        let hushed = world
            .context_ref()
            .entities
            .get(id)
            .is_some_and(|entity| entity.base.silent);
        if !hushed {
            let block = plank_types::BlockPos::new(
                super::flight::mth_floor_double(facts.dragon_at.x),
                super::flight::mth_floor_double(facts.dragon_at.y),
                super::flight::mth_floor_double(facts.dragon_at.z),
            );
            world
                .context()
                .events
                .push(crate::world::events::WorldEvent::LevelEvent {
                    event: 1028,
                    pos: block,
                    data: 0,
                    global: true,
                    except: None,
                });
        }
    }
}

/// The finish: the last share, the death observation, the fight notification, and
/// only then the removal.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "experience share floors to a count"
)]
fn finish_climb(world: &mut dyn BlockWorld, id: i32, facts: &ClimbFacts) {
    if facts.drops_allowed {
        let share = (facts.total_xp as f32 * 0.2).floor() as i32;
        crate::entity::orb::award(world, facts.dragon_at, share);
    }
    let kind_name = world
        .context_ref()
        .entities
        .get(id)
        .and_then(|entity| crate::entity::types::type_name(entity.base.type_id))
        .unwrap_or("");
    world
        .context()
        .observe(|| crate::hooks::Observed::EntityDied {
            entity: id,
            entity_type: kind_name,
            cause: "minecraft:player_attack".to_owned(),
        });
    // The fight manager activates the exit portal, the egg and the next gateway.
    let uuid = world
        .context_ref()
        .entities
        .get(id)
        .map_or(0, |entity| entity.base.uuid);
    world
        .context()
        .end_fight_events
        .push(crate::world::EndFightEvent::DragonKilled { id, uuid });
    // `tickDeath`'s finish, after the removal: `entity_die` at the dragon (read after
    // the climb's last step, itself the source).
    let pos = world
        .context_ref()
        .entities
        .get(id)
        .map_or(facts.dragon_at, |entity| entity.base.pos);
    mob::remove_mob(world, id, RemovalReason::Killed);
    world.post_game_event(
        crate::world::game_event::GameEvent::ENTITY_DIE,
        pos,
        &crate::world::game_event::GameEventContext::of(crate::entity::EntityRef::Stored(id)),
    );
}
