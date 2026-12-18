//! The live omen effects (M11e): `BadOmenMobEffect` and `RaidOmenMobEffect` ticking on a player.
//!
//! The effect dispatcher ([`crate::living::effects::behaviour::apply_tick`]) calls these for a
//! player holding bad omen (every tick) or raid omen (its last tick). They build the domain's
//! [`OmenPlayer`] from the living state and the level, run the rules of [`super::omen`] over a
//! level that keeps its raids in the [`RaidLevel`](super::raid_store::RaidLevel) store, and
//! apply the outcome: a consumed bad omen adds the raid omen effect and remembers where; the
//! raid omen starts or extends the raid there.

use plank_types::BlockPos;

use super::omen::{
    NoOmenHooks, OmenEffect, OmenPlayer, OmenRaid, OmenWorld, RaidOmen, absorb_raid_omen,
    bad_omen_tick as bad_omen_rules, raid_omen_tick as raid_omen_rules,
};
use super::raid::{RaidData, RaidStatus, VALID_RAID_RADIUS_SQR};
use crate::living::effects::behaviour::names_of;
use crate::living::effects::{MobEffectInstance, add_effect, effect_id};
use crate::living::{LivingCtx, LivingState};
use crate::world::BlockWorld;

/// The omen rules' level over a [`BlockWorld`] whose raids are in its saved data.
struct BlockOmenWorld<'a> {
    world: &'a mut dyn BlockWorld,
    /// `ServerLevel.isVillage` at the player's position (read once: it needs the POI manager).
    village: bool,
    /// The raid [`OmenWorld::get_or_create_raid`] made, until it is registered.
    pending: Option<RaidData>,
}

impl BlockOmenWorld<'_> {
    fn view(data: &RaidData) -> OmenRaid {
        OmenRaid {
            id: data.id,
            omen_level: data.raid_omen_level,
            started: data.started,
            in_progress: data.status == RaidStatus::Ongoing,
            registered: true,
        }
    }
}

impl OmenWorld for BlockOmenWorld<'_> {
    fn difficulty(&self) -> i32 {
        self.world.context_ref().environment.difficulty
    }

    fn raids_enabled(&self) -> bool {
        self.world.context_ref().rules.raids
    }

    fn can_start_raid(&self, _pos: BlockPos) -> bool {
        self.world.context_ref().environment.dimension != "minecraft:the_nether"
    }

    fn is_village(&self, _pos: BlockPos) -> bool {
        self.village
    }

    fn village_pois(&self, pos: BlockPos, radius: i32) -> Vec<BlockPos> {
        self.world.village_pois_in_range(pos, radius)
    }

    fn raid_at(&self, pos: BlockPos) -> Option<OmenRaid> {
        let store = self.world.raid_store()?;
        let id = store.get_nearby_raid(pos, VALID_RAID_RADIUS_SQR)?;
        store.get(id).map(Self::view)
    }

    fn get_or_create_raid(&mut self, center: BlockPos, difficulty: i32) -> OmenRaid {
        if let Some(raid) = self.raid_at(center) {
            return raid;
        }
        // Paper's `getUniqueId` runs after the event: the id is known to the event but the
        // counter advances when the raid is registered.
        let id = self
            .world
            .raid_store()
            .map_or(1, |store| store.peek_next_id() + 1);
        self.pending = Some(RaidData::create(id, center, difficulty));
        OmenRaid {
            id,
            omen_level: 0,
            started: false,
            in_progress: true,
            registered: false,
        }
    }

    fn register_raid(&mut self, raid: i32) {
        let Some(data) = self.pending.take().filter(|data| data.id == raid) else {
            return;
        };
        if let Some(store) = self.world.raid_level().and_then(|level| level.raids_mut()) {
            let _ = store.next_id();
            store.put(data);
        }
        let _ = self.world.context().raids.entry(raid, || i64::from(raid));
    }

    fn absorb_raid_omen(&mut self, raid: i32, player: i32, amplifier: Option<i32>) -> i32 {
        let (started, level) =
            if let Some(data) = self.pending.as_mut().filter(|data| data.id == raid) {
                data.raid_omen_level = absorb_raid_omen(data.raid_omen_level, amplifier);
                (data.started, data.raid_omen_level)
            } else {
                self.world
                    .raid_level()
                    .and_then(|level| level.raids_mut())
                    .and_then(|store| store.get_mut(raid))
                    .map_or((true, 0), |data| {
                        let started = data.started;
                        data.raid_omen_level = absorb_raid_omen(data.raid_omen_level, amplifier);
                        (started, data.raid_omen_level)
                    })
            };
        // `Raid.absorbRaidOmen`: before the first wave spawns, the omen's player is
        // credited with triggering the raid.
        if !started {
            let award = &mut self.world.context().award;
            award.award_stat(player, crate::stat::custom::RAID_TRIGGER, 1);
            award.trigger(player, crate::award::trigger::RAID_OMEN);
        }
        level
    }

    fn mark_raids_dirty(&mut self) {
        if let Some(level) = self.world.raid_level() {
            level.mark_raids_dirty();
        }
    }

    fn level_key(&self) -> &'static str {
        self.world.context_ref().environment.dimension
    }
}

/// The player as the omen rules see them, `None` for a non-player or a player the level does
/// not list.
fn omen_player(state: &LivingState, ctx: &mut dyn LivingCtx) -> Option<OmenPlayer> {
    if !ctx.is_player() {
        return None;
    }
    let entity = ctx.entity_id();
    let position = ctx.position();
    let facts = ctx
        .world()
        .players()
        .iter()
        .find(|facts| facts.entity_id == entity)
        .copied()?;
    let effect = |name: &str| state.effects.active.get(&effect_id(name));
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor of the coordinate"
    )]
    let block = BlockPos::new(
        position.x.floor() as i32,
        position.y.floor() as i32,
        position.z.floor() as i32,
    );
    let mut player = OmenPlayer::new(entity, facts.uuid, block);
    player.spectator = facts.spectator;
    player.bad_omen = effect(names_of::BAD_OMEN).map(|instance| OmenEffect {
        amplifier: instance.amplifier,
        duration: instance.duration,
    });
    player.raid_omen = effect(names_of::RAID_OMEN)
        .map(|instance| RaidOmen::new(instance.amplifier, instance.duration));
    player.raid_omen_position = state.raid_omen_position;
    Some(player)
}

/// `BadOmenMobEffect.applyEffectTick`: whether the effect stays. A consumed bad omen adds the
/// raid omen of its amplifier and remembers the position.
pub fn bad_omen_tick(state: &mut LivingState, ctx: &mut dyn LivingCtx) -> bool {
    let Some(mut player) = omen_player(state, ctx) else {
        return true;
    };
    let village = ctx
        .world()
        .poi_manager()
        .is_some_and(|poi| poi.is_close_to_village(player.position, 1));
    let mut hooks = NoOmenHooks;
    let stays = {
        let world = BlockOmenWorld {
            world: ctx.world(),
            village,
            pending: None,
        };
        bad_omen_rules(&mut player, &world, &mut hooks)
    };
    if !stays && let Some(omen) = player.raid_omen {
        state.raid_omen_position = player.raid_omen_position;
        let instance = MobEffectInstance::new(
            effect_id(names_of::RAID_OMEN),
            super::omen::RAID_OMEN_DURATION,
            omen.level,
        );
        add_effect(state, ctx, instance);
    }
    stays
}

/// `RaidOmenMobEffect.applyEffectTick` (its last tick): starts or extends the raid at the
/// remembered position. Whether the effect stays.
pub fn raid_omen_tick(state: &mut LivingState, ctx: &mut dyn LivingCtx) -> bool {
    let Some(mut player) = omen_player(state, ctx) else {
        return true;
    };
    let hooks = ctx.world().context_ref().hooks.clone();
    let mut omen_hooks = NoOmenHooks;
    let stays = {
        let mut world = BlockOmenWorld {
            world: ctx.world(),
            village: false,
            pending: None,
        };
        raid_omen_rules(&mut player, &mut world, &*hooks, &mut omen_hooks)
    };
    state.raid_omen_position = player.raid_omen_position;
    stays
}

#[cfg(test)]
mod tests;
