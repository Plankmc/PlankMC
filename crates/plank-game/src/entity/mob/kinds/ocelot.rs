//! `minecraft:ocelot` (M11d CT): the species data and behaviour of the ocelot.
//!
//! **Record.** [`OcelotData`] holds `Trusting`, saved under its key and synched as
//! `DATA_TRUSTING`. Feeding an untrusted ocelot its food rolls trust once in three (`E`).
//!
//! **Goals.** Float 1, ocelot tempt 0.6 with `#ocelot_food` 3, leap 7, ocelot attack 8, breed
//! 0.8 9, water-avoiding stroll 10, look at player 11; targets chicken and the baby-on-land
//! turtle at 1. Until trusting it runs an avoid-players goal at 4.
//!
//! **Spawn.** Ocelots spawn in jungles: the biome placement draws `nextInt(3) != 0`, and the
//! obstruction check wants an unobstructed box without liquid, at or above sea level, over
//! grass or leaves.
//!
//! The cat conversion of a trusted ocelot's offspring is not in 26.3 (a bred ocelot is an
//! ocelot), so only the trusting flag and its goals are implemented.

use plank_items::ItemId;
use plank_nbt::Compound;
use plank_types::BlockPos;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::cow::item_tagged;
use crate::entity::ai::MobAi;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;

/// `Ocelot`'s fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OcelotData {
    /// `Trusting` (synched `DATA_TRUSTING`).
    pub trusting: bool,
    /// Whether the tempt goal runs (`temptGoal.isRunning()`; never saved or synched).
    pub tempted: bool,
}

impl OcelotData {
    /// `readAdditionalSaveData`: `Trusting`, false by default.
    pub fn load(&mut self, nbt: &Compound) {
        self.trusting = nbt.boolean("Trusting").unwrap_or(false);
    }

    /// `addAdditionalSaveData`: always writes `Trusting`.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Trusting", self.trusting);
    }
}

/// The NBT keys the kind's codec owns.
pub const KEYS: &[&str] = &["Trusting"];

/// The ocelot fields of `species`, if it is an ocelot.
pub const fn data(species: &Species) -> Option<&OcelotData> {
    match species {
        Species::Ocelot(data) => Some(data),
        _ => None,
    }
}

/// The ocelot fields of `species`, mutably.
pub const fn data_mut(species: &mut Species) -> Option<&mut OcelotData> {
    match species {
        Species::Ocelot(data) => Some(data),
        _ => None,
    }
}

/// Whether `species` is an ocelot.
pub const fn is_ocelot(species: &Species) -> bool {
    matches!(species, Species::Ocelot(_))
}

/// `mobInteract`'s species part: feeding an untrusted ocelot within 3 blocks rolls trust
/// (one in three, event 41 on success else 40); `Pass` hands over to the breeding core.
pub fn interact(cx: &mut MobCtx<'_>, player_id: i32, used_hand: Hand) -> InteractionResult {
    let Some(offered_item) = super::cow::hand_item(cx, player_id, used_hand) else {
        return InteractionResult::Pass;
    };
    // Only an untrusted ocelot that is being tempted takes the food as a bid for its
    // trust; anything else is the plain animal interaction.
    let feedable = data(&cx.mob().species).is_some_and(|record| record.tempted && !record.trusting);
    if !feedable || !is_food(offered_item) {
        return InteractionResult::Pass;
    }
    let Some(visitor_facts) = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player_id)
        .copied()
    else {
        return InteractionResult::Pass;
    };
    if crate::entity::ai::goal::target::dist_sqr(cx.base().pos, visitor_facts.feet) >= 9.0 {
        return InteractionResult::Pass;
    }
    cx.use_player_item();
    // One roll in three, drawn only now that every guard passed: zero wins the trust.
    let won_trust = cx.e().next_int(3) == 0;
    if won_trust {
        update(cx, |record| record.trusting = true);
    }
    let trust_event = if won_trust { 41 } else { 40 };
    cx.entity_event(trust_event);
    InteractionResult::Success(SwingSource::Server)
}

/// Changes the ocelot fields of the mob in `cx` and writes their synched values.
fn update(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut OcelotData)) {
    let type_id = cx.type_id();
    let data = match &mut cx.mob_mut().species {
        Species::Ocelot(data) => {
            f(data);
            data.clone()
        }
        _ => return,
    };
    sync_data(type_id, &data, &mut cx.base_mut().data);
}

/// Writes the ocelot's synched values into `synched`.
pub fn sync_data(type_id: i32, data: &OcelotData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_TRUSTING") {
        synched.set_typed(type_id, slot, DataValue::Boolean(data.trusting));
    }
}

/// The ocelot hooks of the D1 dispatch.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: plank_types::Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        // `AgeableMob.finalizeSpawn` then `Mob`'s part; the ocelot's null group is an
        // `AgeableMobGroupData(1.0)` but the first member draws nothing either way.
        fin.generic(group);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: BlockPos,
        l: &mut dyn RandomSource,
    ) -> bool {
        let _ = (type_id, reason);
        check_spawn_rules(world, pos, l)
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn remove_when_far_away(
        &self,
        species: &Species,
        named: bool,
        tick_count: i32,
    ) -> Option<bool> {
        // `Ocelot.removeWhenFarAway`: an untrusted ocelot older than 2400 ticks despawns;
        // Paper keeps a named one (and a leashed one, which custom persistence covers).
        data(species).map(|data| !data.trusting && tick_count > 2400 && !named)
    }

    fn sounds(&self, mob: &Mob, type_id: i32) -> MobSoundSet {
        sounds(mob, type_id)
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn get_breed_offspring(
        &self,
        _cx: &mut MobCtx<'_>,
        _partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        // `Ocelot.getBreedOffspring` is a plain new ocelot: the core's generic child.
        super::super::breeding::BreedOffspring::Generic
    }
}

/// `registerGoals`: see the module documentation.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    crate::entity::ai::goal::feline::register_ocelot_goals(ai, type_id);
}

/// `checkSpawnRules` of the ocelot: the obstruction (at/above sea level over grass or
/// leaves, no liquid) and the one-in-three placement draw.
pub fn check_spawn_rules(
    world: &dyn crate::world::BlockWorld,
    pos: BlockPos,
    l: &mut dyn RandomSource,
) -> bool {
    let sea_level = world.context_ref().environment.sea_level;
    if pos.y < sea_level {
        return false;
    }
    if !crate::fluids::state::fluid_state(world.state(pos)).is_empty() {
        return false;
    }
    let below = world.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
    let standable = crate::blocks::families::state::name(below) == "minecraft:grass_block"
        || crate::blocks::families::state::in_static_tag(below, "minecraft:leaves");
    if !standable {
        return false;
    }
    l.next_int_bounded(3) != 0
}

/// The mob's sound events: the plain ocelot sounds.
pub fn sounds(_mob: &Mob, _type_id: i32) -> MobSoundSet {
    MobSoundSet {
        ambient: sound_id("minecraft:entity.ocelot.ambient"),
        hurt: sound_id("minecraft:entity.ocelot.hurt"),
        death: sound_id("minecraft:entity.ocelot.death"),
        step: None,
    }
}

/// `isFood`: `#minecraft:ocelot_food`.
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, "minecraft:ocelot_food")
}

#[cfg(test)]
#[path = "ocelot/tests.rs"]
mod tests;
