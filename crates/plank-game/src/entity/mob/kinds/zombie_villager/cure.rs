//! `ZombieVillager`'s cure (M11e ZC): the saved conversion fields, the conversion timer and
//! the villager it becomes.
//!
//! A zombie villager with weakness fed a golden apple starts converting: after a delay
//! between [`VILLAGER_CONVERSION_WAIT_MIN`] and [`VILLAGER_CONVERSION_WAIT_MAX`] ticks
//! (shortened near iron bars and beds) it turns into a villager, keeping its villager data,
//! offers, gossip and experience. `ConversionPlayer` is the UUID of the player who started
//! it.
//!
//! **The cure** ([`start_converting`], `ZombieVillager.startConverting`): stores the starter
//! and the time, sets `DATA_CONVERTING_ID`, drops weakness, adds strength for the drawn
//! duration (amplifier `min(difficulty - 1, 0)`, so −1 on peaceful) and broadcasts entity
//! event 16 (the client plays the cure sound from its own random).
//!
//! **The timer** ([`tick_conversion`], `ZombieVillager.tick`): every tick of a live
//! converting zombie takes [`conversion_progress`] off the conversion time and finishes at
//! zero or below. The progress is 1, plus on `E.nextFloat() < 0.01` a scan of the 8×8×8 box
//! around the mob for blocks in `#minecraft:speeds_up_zombie_villager_curing` (at most
//! [`MAX_SPECIAL_BLOCKS_COUNT`]), each rolling `E.nextFloat() < 0.3` for one more.
//!
//! **The finish** (`finish_conversion`, `ZombieVillager.finishConversion`): a
//! `ConversionParams.single(this, false, false)` conversion to a villager with Paper's
//! `EntityTransformEvent` reason `CURED`. Its callback drops the equipment whose drop chance
//! is preserved, gives the villager the armour it may not lose (curse of binding), then sets
//! the villager data finalized flag, the data itself, the gossip, the offers and the XP,
//! finalizes the spawn, and for a starter that is a player in the level adds the
//! `ZOMBIE_VILLAGER_CURED` reputation event (the advancement trigger is not modelled). The
//! nausea and the level event 1027 follow. A cancelled transform stops the conversion
//! (Paper's SPIGOT-5208: conversion time −1, no converting flag, no starter, no strength).

use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::ZombieVillagerData;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::anger::{uuid_from_ints, uuid_to_ints};
use crate::entity::mob::convert::{ConversionParams, convert_to_with};
use crate::entity::mob::kinds::villager;
use crate::entity::mob::living::with_living;
use crate::entity::mob::species::Species;
use crate::entity::mob::{MobCtx, spawn};
use crate::entity::{Entity, EntityKind};
use crate::hooks::{SpawnReason, TransformReason};
use crate::living::effects::{self, MobEffectInstance};
use crate::village::gossip::{GossipContainer, ReputationEvent};
use crate::village::offers::MerchantOffers;

/// `ZombieVillager.VILLAGER_CONVERSION_WAIT_MIN`.
pub const VILLAGER_CONVERSION_WAIT_MIN: i32 = 3600;
/// `ZombieVillager.VILLAGER_CONVERSION_WAIT_MAX`.
pub const VILLAGER_CONVERSION_WAIT_MAX: i32 = 6000;
/// `ZombieVillager.MAX_SPECIAL_BLOCKS_COUNT`.
pub const MAX_SPECIAL_BLOCKS_COUNT: i32 = 14;
/// `ZombieVillager.SPECIAL_BLOCK_RADIUS`.
pub const SPECIAL_BLOCK_RADIUS: i32 = 4;
/// `ZombieVillager.NOT_CONVERTING`.
pub const NOT_CONVERTING: i32 = -1;

/// The cure's saved fields of a zombie villager.
#[derive(Debug, Clone, PartialEq)]
pub struct CureState {
    /// `villagerConversionTime` (`ConversionTime`); -1 when not converting.
    pub conversion_time: i32,
    /// `conversionStarter` (`ConversionPlayer`), kept as the stored tag.
    pub conversion_player: Option<Tag>,
}

impl Default for CureState {
    fn default() -> Self {
        Self {
            conversion_time: NOT_CONVERTING,
            conversion_player: None,
        }
    }
}

impl CureState {
    /// Whether it is converting (`DATA_CONVERTING_ID`).
    pub const fn converting(&self) -> bool {
        self.conversion_time != NOT_CONVERTING
    }

    /// `readAdditionalSaveData`'s conversion keys: the starter is read only while converting.
    pub fn load(&mut self, nbt: &Compound) {
        self.conversion_time = nbt.int("ConversionTime").unwrap_or(NOT_CONVERTING);
        self.conversion_player = if self.conversion_time == NOT_CONVERTING {
            None
        } else {
            nbt.get("ConversionPlayer").cloned()
        };
    }

    /// `addAdditionalSaveData`'s conversion keys: the time is always written (-1 when not
    /// converting), the starter only when known.
    pub fn save(&self, out: &mut Compound) {
        out.insert("ConversionTime", self.conversion_time);
        if let Some(player) = &self.conversion_player {
            out.insert("ConversionPlayer", player.clone());
        }
    }

    /// The starter's UUID, when the stored tag is a UUID (`UUIDUtil.CODEC`'s int array).
    pub fn starter_uuid(&self) -> Option<u128> {
        match &self.conversion_player {
            Some(Tag::IntArray(words)) => match words.as_slice() {
                [a, b, c, d] => Some(uuid_from_ints([*a, *b, *c, *d])),
                _ => None,
            },
            _ => None,
        }
    }

    /// Stores the starter from a UUID (four big-endian ints), or clears it.
    pub fn set_starter(&mut self, uuid: Option<u128>) {
        self.conversion_player = uuid.map(|uuid| Tag::IntArray(uuid_to_ints(uuid).to_vec()));
    }
}

// =============================================================================================
// The record
// =============================================================================================

/// The zombie villager fields of the mob in `cx`, if it is one.
fn data<'a>(cx: &'a MobCtx<'_>) -> Option<&'a ZombieVillagerData> {
    match &cx.entity()?.kind {
        EntityKind::Mob(mob) => match &mob.species {
            Species::ZombieVillager(data) => Some(data),
            _ => None,
        },
        _ => None,
    }
}

/// The zombie villager fields of the mob in `cx`, mutable.
fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut ZombieVillagerData> {
    cx.entity()?;
    match &mut cx.mob_mut().species {
        Species::ZombieVillager(data) => Some(data),
        _ => None,
    }
}

/// `ZombieVillager.isConverting`.
pub fn converting(cx: &MobCtx<'_>) -> bool {
    data(cx).is_some_and(ZombieVillagerData::converting)
}

/// Writes `DATA_CONVERTING_ID`.
fn set_converting(cx: &mut MobCtx<'_>, converting: bool) {
    let type_id = cx.type_id();
    if let Some(slot) = index(type_id, "DATA_CONVERTING_ID") {
        cx.base_mut()
            .data
            .set_typed(type_id, slot, DataValue::Boolean(converting));
    }
}

// =============================================================================================
// Starting and stopping
// =============================================================================================

/// `ZombieVillager.startConverting(player, time, broadcastEntityEvent)`: the starter and the
/// time, the converting flag, weakness replaced by strength, and the cure entity event.
pub fn start_converting(cx: &mut MobCtx<'_>, player: Option<u128>, time: i32, broadcast: bool) {
    let difficulty = cx.environment().difficulty;
    // `Math.min(difficulty.getId() - 1, 0)`: -1 on peaceful, 0 otherwise.
    let amplifier = (difficulty - 1).min(0);
    {
        let Some(data) = data_mut(cx) else {
            return;
        };
        data.cure.conversion_time = time;
        data.cure.set_starter(player);
    }
    set_converting(cx, true);
    with_living(&mut *cx.world, cx.id, |state, ctx| {
        if let Some(weakness) = plank_data::effects::mob_effect_id("minecraft:weakness") {
            effects::remove_effect(state, ctx, u32::from(weakness));
        }
        if let Some(strength) = plank_data::effects::mob_effect_id("minecraft:strength") {
            effects::add_effect(
                state,
                ctx,
                MobEffectInstance::new(u32::from(strength), time, amplifier),
            );
        }
    });
    if broadcast {
        cx.entity_event(16);
    }
}

/// Paper's `setConversionTime(-1)` (`CraftVillagerZombie`): stops the conversion without
/// converting, clearing the flag, the starter and the strength effect.
pub fn stop_converting(cx: &mut MobCtx<'_>) {
    {
        let Some(data) = data_mut(cx) else {
            return;
        };
        data.cure.conversion_time = NOT_CONVERTING;
        data.cure.set_starter(None);
    }
    set_converting(cx, false);
    with_living(&mut *cx.world, cx.id, |state, ctx| {
        if let Some(strength) = plank_data::effects::mob_effect_id("minecraft:strength") {
            effects::remove_effect(state, ctx, u32::from(strength));
        }
    });
}

// =============================================================================================
// The timer
// =============================================================================================

/// `ZombieVillager.getConversionProgress`: one tick, plus one per special block near the
/// mob whose own roll passed. The block scan runs on `E.nextFloat() < 0.01`.
pub fn conversion_progress(cx: &mut MobCtx<'_>) -> i32 {
    let mut amount = 1;
    if cx.e().next_float() < 0.01 {
        let pos = cx.base().pos;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Java's (int) cast of the position"
        )]
        let (x, y, z) = (pos.x as i32, pos.y as i32, pos.z as i32);
        let mut special_blocks = 0;
        'scan: for xx in (x - SPECIAL_BLOCK_RADIUS)..(x + SPECIAL_BLOCK_RADIUS) {
            for yy in (y - SPECIAL_BLOCK_RADIUS)..(y + SPECIAL_BLOCK_RADIUS) {
                for zz in (z - SPECIAL_BLOCK_RADIUS)..(z + SPECIAL_BLOCK_RADIUS) {
                    if special_blocks >= MAX_SPECIAL_BLOCKS_COUNT {
                        break 'scan;
                    }
                    let pos = BlockPos::new(xx, yy, zz);
                    if !crate::blocks::families::state::in_tag(
                        cx.world.state(pos),
                        "minecraft:speeds_up_zombie_villager_curing",
                    ) {
                        continue;
                    }
                    if cx.e().next_float() < 0.3 {
                        amount += 1;
                    }
                    special_blocks += 1;
                }
            }
        }
    }
    amount
}

/// `ZombieVillager.tick`'s conversion: a live converting mob counts down and finishes at
/// zero.
pub fn tick_conversion(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() || !converting(cx) {
        return;
    }
    let amount = conversion_progress(cx);
    let time = {
        let Some(data) = data_mut(cx) else {
            return;
        };
        data.cure.conversion_time -= amount;
        data.cure.conversion_time
    };
    if time <= 0 {
        finish_conversion(cx);
    }
}

// =============================================================================================
// Finishing
// =============================================================================================

/// `ZombieVillager.finishConversion`: the conversion to a villager and its transfer, then
/// Paper's stop on a cancelled transform.
fn finish_conversion(cx: &mut MobCtx<'_>) {
    let Some(to_type) = crate::entity::types::type_id("minecraft:villager") else {
        return;
    };
    let converted = convert_to_with(
        cx,
        to_type,
        TransformReason::Cured,
        ConversionParams::single(false, false),
        transfer,
    );
    if converted.is_none() && cx.entity().is_some() {
        // Paper (SPIGOT-5208): a cancelled conversion stops instead of retrying every tick.
        stop_converting(cx);
    }
    if let Some(id) = converted
        && let Some(nausea) = plank_data::effects::mob_effect_id("minecraft:nausea")
    {
        // `villager.addEffect(NAUSEA, 200, 0)`, after the entity joined the level.
        with_living(&mut *cx.world, id, |state, ctx| {
            effects::add_effect(
                state,
                ctx,
                MobEffectInstance::new(u32::from(nausea), 200, 0),
            );
        });
    }
}

/// The conversion's `afterConversion` callback: the equipment, the villager's data, offers,
/// gossip and XP, the spawn finalize, and the cured reputation event.
fn transfer(cx: &mut MobCtx<'_>, converted: &mut Entity) {
    let Some(old) = data(cx).cloned() else {
        return;
    };
    preserve_equipment(cx, converted);
    {
        let EntityKind::Mob(new_mob) = &mut converted.kind else {
            return;
        };
        let Some(state) = villager::state_mut(new_mob) else {
            return;
        };
        state.set_finalized(old.finalized);
        // `setVillagerData` drops the offers when the profession changed; the transfer below
        // restores the zombie's list.
        state.set_data(old.villager);
        if let Some(gossips) = old.gossips.as_ref().and_then(gossip_from_tag) {
            state.gossips = gossips;
        }
        if let Some(offers) = old.offers.as_ref().and_then(offers_from_tag) {
            state.offers = Some(offers);
        }
        state.xp = old.xp;
    }
    // `villager.finalizeSpawn(level, difficulty, CONVERSION, null)`: no spawn reason for a
    // conversion exists yet, so the default one. It cannot change the transferred data
    // (finalized) nor reset the profession (not a breeding spawn).
    spawn::finalize_spawn(
        &mut *cx.world,
        converted,
        SpawnReason::Default,
        &mut spawn::SpawnGroupData::default(),
    );
    // `villager.refreshBrain(level)` is the villager brain's (BA), not installed here.
    credit_converter(cx, converted, old.cure.starter_uuid());
    // `level.levelEvent(null, 1027, this.blockPosition(), 0)` unless silent.
    if !cx.base().silent {
        let pos = cx.base().block_pos();
        cx.world
            .context()
            .events
            .push(crate::world::events::WorldEvent::LevelEvent {
                event: 1027,
                pos,
                data: 0,
                global: false,
                except: None,
            });
    }
}

/// `Mob.dropPreservedEquipment(level, stack -> !has(PREVENT_ARMOR_CHANGE))` and the
/// villager's slots: the armour that may not be dropped moves over, a preserved-drop item is
/// dropped, the rest goes with the discarded zombie.
fn preserve_equipment(cx: &mut MobCtx<'_>, converted: &mut Entity) {
    let pos = cx.base().pos;
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    if let Some(entity) = cx.world.context().entities.get_mut(cx.id)
        && let EntityKind::Mob(old_mob) = &mut entity.kind
    {
        for slot in EquipmentSlot::ALL {
            let stack = old_mob.mob.equipment.get(*slot).clone();
            if stack.is_empty() {
                continue;
            }
            if crate::enchant::prevents_armor_change(&stack) {
                kept.push((*slot, stack));
            } else if old_mob.mob.drop_chances.is_preserved(*slot) {
                old_mob
                    .mob
                    .equipment
                    .set(*slot, plank_items::ItemStack::EMPTY);
                dropped.push(stack);
            }
        }
    }
    for stack in dropped {
        crate::entity::mob::death::spawn_at_location(cx.world, [pos.x, pos.y, pos.z], stack);
    }
    if let EntityKind::Mob(new_mob) = &mut converted.kind {
        for (slot, stack) in kept {
            new_mob.mob.equipment.set(slot, stack);
        }
    }
}

/// `level.onReputationEvent(ZOMBIE_VILLAGER_CURED, player, villager)`: the cured villager
/// gossips about its converter, when that player is in the level.
fn credit_converter(cx: &mut MobCtx<'_>, converted: &mut Entity, starter: Option<u128>) {
    let Some(uuid) = starter else {
        return;
    };
    let player = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.uuid == uuid)
        .map(|facts| facts.entity_id);
    let Some(player) = player else {
        return;
    };
    if cx.players.living(player).is_none() {
        return;
    }
    // `CriteriaTriggers.CURED_ZOMBIE_VILLAGER.trigger(serverPlayer, this, villager)`,
    // before the reputation event of the same vanilla block.
    let zombie = crate::entity::mob::tame::fact_of_cx(cx);
    let villager = crate::entity::mob::tame::fact_of(converted);
    cx.world.context().award.trigger_facts(
        player,
        crate::award::trigger::CURED_ZOMBIE_VILLAGER,
        crate::award::TriggerFacts {
            zombie: Some(zombie),
            villager: Some(villager),
            ..crate::award::TriggerFacts::default()
        },
    );
    if let EntityKind::Mob(new_mob) = &mut converted.kind
        && let Some(state) = villager::state_mut(new_mob)
    {
        state
            .gossips
            .on_reputation_event(ReputationEvent::ZombieVillagerCured, uuid);
    }
}

/// The `Gossips` tag as the villager's container: a list reads through the container's codec,
/// anything else is a failed read (vanilla's null).
fn gossip_from_tag(tag: &Tag) -> Option<GossipContainer> {
    if !matches!(tag, Tag::List(_)) {
        return None;
    }
    let mut stored = Compound::new();
    stored.insert("Gossips", tag.clone());
    let mut gossips = GossipContainer::default();
    gossips.load(&stored);
    Some(gossips)
}

/// The `Offers` tag as the merchant's list: a compound reads through the offer codec,
/// anything else is a failed read (vanilla's null).
fn offers_from_tag(tag: &Tag) -> Option<MerchantOffers> {
    let mut stored = Compound::new();
    stored.insert("Offers", tag.clone());
    MerchantOffers::from_nbt(&stored)
}
