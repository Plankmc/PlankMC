//! `minecraft:donkey` (M11d HC): a chested horse whose chest can be equipped, with the
//! abstract horse's shared behaviour and HA's horse goals.
//!
//! **Data**: the horse base ([`HorseData`]) and the chest ([`ChestData`]). The chest flag is
//! saved as `ChestedHorse`; the fifteen chest stacks are the `Items` list, written only while
//! chested.
//!
//! **Attributes**: `AbstractChestedHorse.randomizeAttributes` draws only the maximum health
//! (`15 + nextInt(8) + nextInt(9)`) from the level random, after the ageable group data
//! (`0.2` baby chance) is made.
//!
//! **Interaction**: food first, then the angry rear of an untamed donkey, then a chest on a
//! tamed adult one, then the abstract horse's saddle, armour, breeding and mount rules.
//!
//! **Offspring**: a horse partner makes a mule, a donkey partner a donkey; the mule is
//! sterile.

use plank_nbt::Compound;

use super::abstract_chested_horse::{self, ChestData};
use super::abstract_horse::{self, HorseData};
use crate::entity::data::SynchedData;

/// `Donkey`'s fields: the horse base and the chest.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DonkeyData {
    /// `AbstractHorse`'s fields.
    pub horse: HorseData,
    /// `AbstractChestedHorse`'s chest.
    pub chest: ChestData,
}

impl DonkeyData {
    /// `readAdditionalSaveData`'s species part: the abstract horse's keys, the chest flag and
    /// the chest inventory.
    pub fn load(&mut self, nbt: &Compound) {
        self.horse.load(nbt);
        self.chest.load(nbt);
        let _locked = self.chest.load_inventory(nbt, &mut self.horse.inventory);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        self.horse.save(out);
        self.chest.save(out);
        self.chest.save_inventory(out, &self.horse.inventory);
    }
}

/// `Donkey`'s hooks: HC overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn player_controls(&self, mob: &super::super::Mob, _hands: &[plank_items::ItemId]) -> bool {
        super::abstract_horse::player_controls(mob)
    }
    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        crate::entity::mob::kinds::horse::register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut crate::entity::mob::spawn::Finalize<'_, '_>,
        group: &mut crate::entity::mob::spawn::SpawnGroupData,
        pos: plank_types::Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        abstract_chested_horse::finalize(fin, group);
    }

    fn interact(
        &self,
        cx: &mut super::super::MobCtx<'_>,
        player: i32,
        hand: crate::interaction::place_context::Hand,
    ) -> crate::interaction::use_on::InteractionResult {
        interact(cx, player, hand)
    }

    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        crate::entity::mob::kinds::horse::check_spawn_rules(world, reason, pos)
    }

    fn pre_ai_step(&self, cx: &mut super::super::MobCtx<'_>) {
        crate::entity::mob::kinds::horse::pre_ai_step(cx);
    }

    fn ai_step(&self, cx: &mut super::super::MobCtx<'_>) {
        crate::entity::mob::kinds::horse::ai_step(cx);
    }

    fn post_tick(&self, cx: &mut super::super::MobCtx<'_>) {
        crate::entity::mob::kinds::horse::post_tick(cx);
    }

    fn after_hurt(
        &self,
        cx: &mut super::super::MobCtx<'_>,
        _source: &crate::living::damage::DamageSource,
        outcome: &crate::living::damage::HurtOutcome,
    ) {
        if outcome.hurt {
            crate::entity::mob::kinds::horse::after_hurt(cx);
        }
    }

    fn is_food(&self, item: plank_items::ItemId) -> bool {
        abstract_horse::is_food(item)
    }

    fn sounds(&self, _mob: &super::super::Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds()
    }

    fn experience_reward(&self, cx: &mut super::super::MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn can_use_saddle(&self, mob: &super::super::Mob) -> bool {
        crate::entity::mob::kinds::horse::can_use_saddle(mob)
    }

    fn can_jump(&self, mob: &super::super::Mob) -> bool {
        crate::entity::mob::kinds::horse::can_jump(mob)
    }

    fn on_player_jump(&self, cx: &mut super::super::MobCtx<'_>, power: i32) {
        crate::entity::mob::kinds::horse::on_player_jump(cx, power);
    }

    fn handle_start_jump(&self, cx: &mut super::super::MobCtx<'_>, scale: f32) {
        crate::entity::mob::kinds::horse::handle_start_jump(cx, scale);
    }

    fn handle_stop_jump(&self, cx: &mut super::super::MobCtx<'_>) {
        crate::entity::mob::kinds::horse::handle_stop_jump(cx);
    }

    fn tick_ridden(&self, cx: &mut super::super::MobCtx<'_>, rider: i32, input: plank_types::Vec3) {
        crate::entity::mob::kinds::horse::tick_ridden(cx, rider, input);
    }

    fn ridden_input(
        &self,
        mob: &super::super::Mob,
        input: crate::entity::riding::RideInput,
        _game_time: i64,
    ) -> plank_types::Vec3 {
        crate::entity::mob::kinds::horse::ridden_input(mob, input)
    }

    fn ridden_speed(&self, mob: &super::super::Mob, _rider_sprinting: bool) -> f32 {
        crate::entity::mob::kinds::horse::ridden_speed(mob)
    }

    fn get_breed_offspring(
        &self,
        cx: &mut super::super::MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        get_breed_offspring(cx, partner)
    }

    fn can_mate(&self, cx: &super::super::MobCtx<'_>, partner: i32) -> bool {
        // `Donkey.canMate`: the horse family's pair rule with both parents able to parent.
        crate::entity::mob::kinds::horse::can_mate(cx, partner)
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "Owner",
    "Tame",
    "Bred",
    "EatingHaystack",
    "Temper",
    "ChestedHorse",
    "Items",
    "SaddleItem",
    "ArmorItem",
];

/// The synched values the record decides: the horse flags and the chest flag.
pub fn sync_data(type_id: i32, data: &DonkeyData, synched: &mut SynchedData) {
    crate::entity::mob::kinds::horse::sync_data(type_id, &data.horse, synched);
    abstract_chested_horse::sync_data(type_id, &data.chest, synched);
}

/// `AbstractChestedHorse.mobInteract`: the abstract horse's interaction, with a chest equipped
/// on a tamed adult donkey before the saddle and mount branches.
pub fn interact(
    cx: &mut super::super::MobCtx<'_>,
    player: i32,
    hand: crate::interaction::place_context::Hand,
) -> crate::interaction::use_on::InteractionResult {
    if let Some(result) = chest_use(cx, player, hand) {
        return result;
    }
    crate::entity::mob::kinds::horse::interact(cx, player, hand)
}

/// The chest branch of the interaction: `Some` when a chest was equipped (the caller consumes
/// the item), `None` when the abstract horse's rules apply instead.
fn chest_use(
    cx: &mut super::super::MobCtx<'_>,
    player: i32,
    hand: crate::interaction::place_context::Hand,
) -> Option<crate::interaction::use_on::InteractionResult> {
    use crate::interaction::use_on::{InteractionResult, SwingSource};
    if cx.base().vehicle.is_some() || cx.mob().is_baby() {
        return None;
    }
    let sneaking = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .is_some_and(|facts| facts.sneaking);
    let tamed = abstract_horse::with_horse(cx.mob(), HorseData::is_tamed).unwrap_or(false);
    if tamed && sneaking {
        return None;
    }
    let item = super::cow::hand_item(cx, player, hand)?;
    if item.name() != "minecraft:chest" {
        return None;
    }
    if !tamed {
        return None;
    }
    if abstract_chested_horse::chest_of(cx.mob()).is_none_or(|chest| chest.chested) {
        return None;
    }
    abstract_chested_horse::equip_chest(cx, item);
    Some(InteractionResult::Success(SwingSource::Server))
}

/// `Donkey.getBreedOffspring`: a horse partner makes a mule, a donkey partner a donkey, each
/// with the mixed offspring attributes; anything else is no child.
pub fn get_breed_offspring(
    cx: &mut super::super::MobCtx<'_>,
    partner: i32,
) -> super::super::breeding::BreedOffspring {
    use super::super::breeding::BreedOffspring;
    let partner_species = match cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|entity| &entity.kind)
    {
        Some(crate::entity::EntityKind::Mob(mob)) => mob.species.clone(),
        _ => return BreedOffspring::Generic,
    };
    let child_type = match partner_species {
        super::super::species::Species::Horse(_) => "minecraft:mule",
        super::super::species::Species::Donkey(_) => "minecraft:donkey",
        _ => return BreedOffspring::Generic,
    };
    let Some(type_id) = crate::entity::types::type_id(child_type) else {
        return BreedOffspring::Generic;
    };
    let pos = cx.base().pos;
    let attributes = super::horse::offspring_attributes(cx, partner);
    let mut child = super::super::spawn::create(cx.world, type_id, pos);
    super::horse::apply_offspring_attributes(&mut child, &attributes);
    BreedOffspring::Child(Box::new(child))
}

/// `Donkey`'s sound set: the donkey's own ambient, hurt and death, the horse's step.
pub fn sounds() -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    MobSoundSet {
        ambient: sound_id("minecraft:entity.donkey.ambient"),
        hurt: sound_id("minecraft:entity.donkey.hurt"),
        death: sound_id("minecraft:entity.donkey.death"),
        step: sound_id("minecraft:entity.horse.step"),
    }
}

#[cfg(test)]
mod tests;
