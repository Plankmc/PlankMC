//! Mob conversions (M11a design D11, ZS): `convertTo` with the `entity.transform` hook, and
//! `ConversionTracker.tick` (the zombie's and husk's drowning, the skeleton's freezing).
//!
//! **`convertTo`** ([`convert_to`], research M3.1–M3.3, `ConversionType.SINGLE`): the new mob
//! is created first (its constructor draws from `E`), then it takes over the old one's
//! position, rotation, motion, equipment with its drop chances, fall distance, gliding flag,
//! hurt time, the recent player damage credit, body yaw, ground flag, absorption, baby flag,
//! `CanPickUpLoot`, handedness, `NoAI`, persistence, custom name, invulnerability, silence,
//! gravity, portal cooldown, tags and a zombie's door breaking; once it joined the level,
//! its leash, the old mob's first rider and the old vehicle re-attach to it
//! (`transfer_links`). The conversion's own step
//! follows: a zombie target runs `handleAttributes` (from `E`, as a conversion: no heal), then
//! the conversion's level event (1040 zombie to drowned, 1041 husk to zombie, 1048 skeleton to
//! stray) unless the new mob is silent. Then Paper's `entity.transform` hook (a cancel keeps
//! the old mob; its draws stay made), the add (`entity.spawn` with reason `DROWNED` or
//! `FROZEN`), the old mob's effects copied onto the new one, and the old mob's removal
//! (discarded).
//!
//! **Parameters** (M11c1 SK, [`ConversionParams`], vanilla's `ConversionParams.single`): a
//! conversion that does not keep the equipment copies no slot (the old mob keeps its items and
//! is discarded with them); one that does not preserve `CanPickUpLoot` leaves the new mob's
//! own. The captured team moves to the new mob's UUID (in the level's rules snapshot at
//! once, on the application's board at the next drain). The converting kind's callback ([`convert_to_with`], the
//! pig's golden sword, the piglins' and hoglins' nausea) runs after the conversion's own step
//! and before the hook. The old brain's `angry_at` goes to the new brain when the new one has
//! that memory, without an expiry (M11c1 PG, [`copy_angry_at`]; a mob converting during its own
//! AI step passes it through its callback).
//!
//! **Draw-only conversions** (design D11): a target type Plank does not simulate yet (the
//! drowned, the stray) makes the constructor's draws and the `handleAttributes` draws of a
//! zombie kind, then spawns nothing and keeps the old mob (a known difference): the tracker
//! treats it like a cancel.
//!
//! **The tracker** ([`tick_tracker`]): alive and not `NoAI`; while afflicted it counts the
//! affliction time up to its total, then converts after the conversion time (counting down
//! below 0); not afflicted resets the affliction time to −1 and stops converting. A
//! conversion that returns nothing resets the conversion time to its total (Paper).

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;

use super::species::{ConversionTracker, Species};
use super::{MobCtx, spawn};
use crate::entity::data::{DataValue, index};
use crate::entity::leash::Holder;
use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason};
use crate::hooks::{Decision, EntityTransform, Observed, SpawnReason, TransformReason};
use crate::world::events::WorldEvent;

/// The equipment slots in `EquipmentSlot.VALUES` order.
const SLOTS: [EquipmentSlot; 8] = [
    EquipmentSlot::Mainhand,
    EquipmentSlot::Offhand,
    EquipmentSlot::Feet,
    EquipmentSlot::Legs,
    EquipmentSlot::Chest,
    EquipmentSlot::Head,
    EquipmentSlot::Body,
    EquipmentSlot::Saddle,
];

/// The level event a conversion from `from` to `to` plays (entity type names).
fn conversion_event(from: &str, to: &str) -> Option<i32> {
    match (from, to) {
        ("minecraft:zombie", "minecraft:drowned") => Some(1040),
        ("minecraft:husk", "minecraft:zombie") => Some(1041),
        ("minecraft:skeleton", "minecraft:stray") => Some(1048),
        ("minecraft:zombie", "minecraft:frostbite") => Some(1056),
        ("minecraft:frostbite", "minecraft:zombie") => Some(1057),
        ("minecraft:drowned", "minecraft:zombie") => Some(1058),
        _ => None,
    }
}

/// Whether type `name` is a `Zombie` subclass (a zombie's own conversions, from and to one,
/// run `handleAttributes`; M11c1 PG: a pig's or a piglin's zombified piglin does not).
fn is_zombie_kind(name: &str) -> bool {
    matches!(
        name,
        "minecraft:zombie"
            | "minecraft:husk"
            | "minecraft:drowned"
            | "minecraft:zombie_villager"
            | "minecraft:zombified_piglin"
            | "minecraft:frostbite"
    )
}

/// Paper's spawn reason of a conversion's add.
const fn spawn_reason(reason: TransformReason) -> SpawnReason {
    match reason {
        TransformReason::Drowned => SpawnReason::Drowned,
        TransformReason::Frozen => SpawnReason::Frozen,
        TransformReason::Lightning => SpawnReason::Lightning,
        TransformReason::PiglinZombified => SpawnReason::PiglinZombified,
        TransformReason::Infection => SpawnReason::Infection,
        _ => SpawnReason::Default,
    }
}

/// `ConversionParams.single(mob, keepEquipment, preserveCanPickUpLoot)` (the mob's team
/// is captured by the conversion itself, see [`captured_team`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConversionParams {
    /// `keepEquipment`: every equipment slot moves to the new mob with its drop chance.
    pub keep_equipment: bool,
    /// `preserveCanPickUpLoot`: the new mob takes the old one's `CanPickUpLoot`.
    pub preserve_can_pick_up_loot: bool,
    /// A conversion sound that overrides the one derived from the type pair (the freezing
    /// trackers play a different sound for the same pair than the drowning ones).
    pub sound_override: Option<i32>,
}

impl ConversionParams {
    /// `ConversionParams.single(mob, keepEquipment, preserveCanPickUpLoot)`.
    pub const fn single(keep_equipment: bool, preserve_can_pick_up_loot: bool) -> Self {
        Self {
            keep_equipment,
            preserve_can_pick_up_loot,
            sound_override: None,
        }
    }

    /// The params with a conversion sound override.
    #[must_use]
    pub const fn with_sound(mut self, sound: Option<i32>) -> Self {
        self.sound_override = sound;
        self
    }
}

/// `convertTo(type, ConversionParams.single(this, true, true))` of the mob in `cx` (the
/// conversion trackers'): see [`convert_to_with`].
pub fn convert_to(cx: &mut MobCtx<'_>, to_type: i32, reason: TransformReason) -> Option<i32> {
    convert_to_with(
        cx,
        to_type,
        reason,
        ConversionParams::single(true, true),
        |_, _| {},
    )
}

/// `convertTo(type, params, afterConversion)` of the mob in `cx`: the new mob's entity id,
/// `None` when nothing converted (the hook cancelled it, the target type is not simulated, or
/// the mob is gone). `after` gets the old mob and the new record before the hook and the add.
/// On success the mob in `cx` has left the store.
pub fn convert_to_with(
    cx: &mut MobCtx<'_>,
    to_type: i32,
    reason: TransformReason,
    params: ConversionParams,
    after: impl FnOnce(&mut MobCtx<'_>, &mut Entity),
) -> Option<i32> {
    convert_to_gated(cx, to_type, reason, params, after, |cx, to_name| {
        let from = cx.id;
        let hooks = cx.hooks();
        let scope = cx.world.context_ref().hook_scope();
        let event = EntityTransform {
            from,
            to_type: to_name,
            reason,
        };
        !matches!(
            hooks.ask(|hooks| hooks.entity_transform(scope, &event)),
            Decision::Cancel
        )
    })
}

/// Paper's `convertTo(type, params, after, null, null)` followed by the caller's own event
/// (M11c1 LT: the pig's `PigZapEvent`): [`convert_to_with`] with `gate` asked instead of the
/// `entity.transform` hook (`false` keeps the old mob, the draws made). The add's spawn reason
/// still follows `reason`.
pub fn convert_to_gated(
    cx: &mut MobCtx<'_>,
    to_type: i32,
    reason: TransformReason,
    params: ConversionParams,
    after: impl FnOnce(&mut MobCtx<'_>, &mut Entity),
    gate: impl FnOnce(&mut MobCtx<'_>, &'static str) -> bool,
) -> Option<i32> {
    if cx.entity().is_none_or(|e| e.base.removal.is_some()) {
        return None;
    }
    let from_name = crate::entity::types::type_name(cx.type_id()).unwrap_or("");
    let to_name = crate::entity::types::type_name(to_type)?;
    let from_uuid = cx.base().uuid;
    let from_team = captured_team(cx.world, from_uuid);
    let pos = cx.base().pos;
    // `Mob.convertTo`: `create` answers nothing for a type peaceful refuses, and the old mob
    // stays.
    if spawn::refused_in_peaceful(cx.world.as_dyn(), to_type) {
        return None;
    }
    let mut converted = spawn::create(cx.world, to_type, pos);
    let simulated = Species::for_type(to_type).has_runtime_codec();
    if !simulated {
        // Design D11: the draws, nothing spawned.
        if is_zombie_kind(from_name) && is_zombie_kind(to_name) {
            spawn::handle_attributes(cx.world, &mut converted, SpawnReason::Drowned);
        }
        return None;
    }
    copy_over(cx, &mut converted, params);
    if is_zombie_kind(from_name) && is_zombie_kind(to_name) {
        spawn::handle_attributes(cx.world, &mut converted, spawn_reason(reason));
    }
    if !converted.base.silent
        && let Some(event) = params
            .sound_override
            .or_else(|| conversion_event(from_name, to_name))
    {
        let at = converted.base.block_pos();
        cx.world.context().events.push(WorldEvent::LevelEvent {
            event,
            pos: at,
            data: 0,
            global: false,
            except: None,
        });
    }
    after(cx, &mut converted);
    let from = cx.id;
    if !gate(cx, to_name) {
        return None;
    }
    let effects: Vec<_> = cx.mob().living.effects.iter().cloned().collect();
    let added = spawn::add_mob(cx.world, converted, spawn_reason(reason));
    if let Some(id) = added {
        transfer_links(cx, from, id);
        if let Some(team) = &from_team
            && let Some(new_uuid) = cx
                .world
                .context_ref()
                .entities
                .get(id)
                .map(|entity| entity.base.uuid)
        {
            transfer_team(cx.world, from_uuid, new_uuid, team);
        }
        super::living::with_living(cx.world, id, |state, ctx| {
            for effect in effects {
                crate::living::effects::add_effect(state, ctx, effect);
            }
        });
        cx.world.context().observe(|| Observed::Transformed {
            from,
            to: id,
            reason,
        });
    }
    super::remove_mob(cx.world, from, RemovalReason::Discarded);
    added
}

/// The scoreboard team of the mob with `uuid` in the level's rules snapshot, captured
/// for a conversion (`ConversionParams.single`'s team; a mob with no team captures none).
pub fn captured_team(world: &dyn crate::world::BlockWorld, uuid: u128) -> Option<String> {
    let holder = crate::lockstep::java_uuid(uuid);
    world
        .context_ref()
        .teams
        .member_team(&holder)
        .map(ToOwned::to_owned)
}

/// `convertCommon`'s team move: `to`'s UUID joins `team` and `from`'s leaves it, in the
/// level's rules snapshot now and on the application's board at the next drain (queued
/// in `pending_team_transfers`).
pub fn transfer_team(
    world: &mut dyn crate::world::BlockWorld,
    from_uuid: u128,
    to_uuid: u128,
    team: &str,
) {
    let from = crate::lockstep::java_uuid(from_uuid);
    let to = crate::lockstep::java_uuid(to_uuid);
    world.context().teams.transfer_member(&from, &to, team);
    world
        .context()
        .pending_team_transfers
        .push(crate::scoreboard::TeamTransfer {
            from,
            to,
            team: team.to_owned(),
        });
}

/// `ConversionType.SINGLE.convert`'s links, once the new mob joined the level: the leash
/// re-attaches to it, the old mob's first rider moves onto it (the new mob's own riders
/// are discarded first and the rider's boarding cooldown is cleared, as the conversion
/// does), and the new mob remounts the old vehicle without mount events. A rider that
/// cannot board stays dismounted, as `startRiding` failing leaves it.
fn transfer_links(cx: &mut MobCtx<'_>, from: i32, to: i32) {
    transfer_leash(cx.world, from, to);
    let first_rider = cx
        .world
        .context_ref()
        .entities
        .get(from)
        .and_then(|entity| entity.base.passenger_ids.first().copied());
    if let Some(rider) = first_rider {
        let own_riders: Vec<i32> = cx
            .world
            .context_ref()
            .entities
            .get(to)
            .map_or_else(Vec::new, |entity| entity.base.passenger_ids.clone());
        for own in own_riders {
            if own != rider && cx.world.context_ref().entities.get(own).is_some() {
                super::remove_mob(cx.world, own, RemovalReason::Discarded);
            }
        }
        if cx.players.living(rider).is_some() {
            crate::entity::mount::dismount_player(cx.world, cx.players, rider);
            crate::entity::mount::mount_player(cx.world, cx.players, rider, to);
        } else {
            crate::entity::mount::dismount(cx.world, rider);
            if let Some(entity) = cx.world.context().entities.get_mut(rider) {
                entity.base.boarding_cooldown = 0;
            }
            crate::entity::mount::mount(cx.world, rider, to);
        }
    }
    let vehicle = cx
        .world
        .context_ref()
        .entities
        .get(from)
        .and_then(|entity| entity.base.vehicle);
    if let Some(vehicle) = vehicle {
        crate::entity::mount::dismount(cx.world, from);
        crate::entity::mount::mount_without_events(cx.world, to, vehicle);
    }
}

/// `SINGLE.convert`'s leash: `to.setLeashedTo(from.getLeashHolder(), true)` when the
/// holder resolves in the level; an unresolved saved holder does not transfer.
fn transfer_leash(world: &mut dyn crate::world::BlockWorld, from: i32, to: i32) {
    let Some(holder) =
        world
            .context_ref()
            .entities
            .get(from)
            .and_then(|entity| match &entity.kind {
                EntityKind::Mob(mob) => mob
                    .mob
                    .leash
                    .as_ref()
                    .and_then(crate::entity::leash::LeashData::holder),
                _ => None,
            })
    else {
        return;
    };
    let holder_ref = match holder {
        Holder::Entity(uuid) => {
            if let Some(id) = world
                .context_ref()
                .entities
                .iter()
                .find(|entity| entity.base.uuid == uuid && entity.base.is_alive())
                .map(|entity| entity.base.id)
            {
                EntityRef::Stored(id)
            } else if let Some(facts) = world.players().iter().find(|facts| facts.uuid == uuid) {
                EntityRef::Player(facts.entity_id)
            } else {
                return;
            }
        }
        Holder::Knot(pos) => {
            let Some(knot) = super::leash::find_knot(world.as_dyn(), pos) else {
                return;
            };
            EntityRef::Stored(knot)
        }
    };
    super::leash::set_leashed_to(world, to, holder_ref);
}

/// `ConversionType.SINGLE.convert` and `convertCommon`: what the new mob takes over from the
/// mob in `cx` (the old mob's equipment is cleared).
fn copy_over(cx: &mut MobCtx<'_>, converted: &mut Entity, params: ConversionParams) {
    let old = cx.base().clone();
    let base = &mut converted.base;
    base.pos = old.pos;
    base.old_pos = old.pos;
    base.yaw = old.yaw;
    base.old_yaw = old.yaw;
    base.pitch = old.pitch;
    base.old_pitch = old.pitch;
    base.motion = old.motion;
    base.fall_distance = old.fall_distance;
    base.on_ground = old.on_ground;
    base.custom_name = old.custom_name;
    base.custom_name_visible = old.custom_name_visible;
    base.invulnerable = old.invulnerable;
    base.invulnerable_time = old.invulnerable_time;
    base.no_gravity = old.no_gravity;
    base.portal_cooldown = old.portal_cooldown;
    base.silent = old.silent;
    base.tags = old.tags;
    base.custom_data = old.custom_data;
    crate::entity::data::sync_loaded_name(base);
    let type_id = base.type_id;
    for (name, value) in [
        ("DATA_SILENT", base.silent),
        ("DATA_NO_GRAVITY", base.no_gravity),
        ("DATA_CUSTOM_NAME_VISIBLE", base.custom_name_visible),
    ] {
        if value && let Some(slot) = index(type_id, name) {
            base.data.set(slot, DataValue::Boolean(true));
        }
    }
    let mut equipment = Vec::new();
    if params.keep_equipment {
        let mob = cx.mob_mut();
        for slot in SLOTS {
            let stack = mob.mob.equipment.set(slot, ItemStack::EMPTY);
            if !stack.is_empty() {
                equipment.push((slot, stack, mob.mob.drop_chances.get(slot)));
            }
        }
    }
    let old_mob = cx.mob();
    let angry_at = old_mob
        .ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .and_then(|brain| {
            brain
                .memories
                .get(crate::entity::ai::brain::memory::MemoryId::AngryAt)
        })
        .cloned();
    let baby = old_mob.is_baby();
    let doors = old_mob.species.zombie().is_some_and(|z| z.can_break_doors);
    let EntityKind::Mob(mob) = &mut converted.kind else {
        return;
    };
    for (slot, stack, chance) in equipment {
        mob.mob.equipment.set(slot, stack);
        mob.mob.drop_chances.set(slot, chance);
    }
    mob.living.fall_flying = old_mob.living.fall_flying;
    mob.living.hurt_time = old_mob.living.hurt_time;
    mob.living.absorption = old_mob.living.absorption;
    // `SINGLE.convert`'s `lastHurtByPlayerMemoryTime` only: the timer (and with it the
    // experience and equipment windows) survives, the attacker identity does not, so
    // the loot table's `killed_by_player` parameter stays unset; recorded
    // identity-less, as a loaded saved credit is.
    mob.mob.last_hurt_by_player = old_mob
        .mob
        .last_hurt_by_player
        .map(|(_, _, time)| (0, -1, time));
    mob.mob.body.body_yaw = old_mob.mob.body.body_yaw;
    mob.mob.body.old_body_yaw = old_mob.mob.body.body_yaw;
    // `ConversionType.SINGLE`: `setSleepingPos`, the synched position without the pose.
    mob.mob.sleeping_pos = old_mob.mob.sleeping_pos;
    if params.preserve_can_pick_up_loot {
        mob.mob.can_pick_up_loot = old_mob.mob.can_pick_up_loot;
    }
    mob.mob.left_handed = old_mob.mob.left_handed;
    mob.mob.no_ai = old_mob.mob.no_ai;
    if old_mob.mob.persistence_required {
        mob.mob.persistence_required = true;
    }
    copy_angry_at(mob, angry_at);
    if doors && let Some(zombie) = mob.species.zombie_mut() {
        zombie.can_break_doors = true;
    }
    let old_ageable = old_mob.mob.ageable;
    // `convertCommon`: the baby flag first (`Mob.setBaby(true)` on the target, even when
    // only one side is ageable), then the age fields when both sides are ageable.
    if baby {
        set_baby_true(converted);
    }
    let EntityKind::Mob(mob) = &mut converted.kind else {
        return;
    };
    if let Some(ageable) = (mob.mob.ageable.as_mut()).zip(old_ageable) {
        ageable.0.age = ageable.1.age;
        ageable.0.forced_age = ageable.1.forced_age;
        ageable.0.forced_age_timer = ageable.1.forced_age_timer;
    }
    spawn::sync_data(converted);
}

/// `Mob.setBaby(true)` of the converted mob (`convertCommon`): the zombie family's flag and
/// speed bonus, the piglin's and the zoglin's own flags, or an ageable target's baby age
/// (the sniffer's longer childhood; a target that cannot be a baby keeps its age).
fn set_baby_true(converted: &mut Entity) {
    enum Target {
        Zombie,
        Piglin,
        Zoglin,
        Ageable(i32),
        None,
    }
    let target = {
        let EntityKind::Mob(mob) = &converted.kind else {
            return;
        };
        if mob.species.zombie().is_some() {
            Target::Zombie
        } else if matches!(mob.species, Species::Piglin(_)) {
            Target::Piglin
        } else if matches!(mob.species, Species::Zoglin(_)) {
            Target::Zoglin
        } else if mob.species.can_be_a_baby() && mob.mob.ageable.is_some() {
            Target::Ageable(if matches!(mob.species, Species::Sniffer(_)) {
                -48_000
            } else {
                super::breeding::BABY_START_AGE
            })
        } else {
            Target::None
        }
    };
    match target {
        Target::Zombie => super::kinds::zombie::set_baby(converted, true),
        Target::Piglin => super::kinds::piglin::set_baby(converted, true),
        Target::Zoglin => {
            let EntityKind::Mob(mob) = &mut converted.kind else {
                return;
            };
            super::kinds::zoglin::set_baby(mob, true);
        }
        Target::Ageable(start) => {
            super::breeding::set_age_of(converted, start);
        }
        Target::None => {}
    }
}

/// `ConversionType`'s `angry_at` copy onto the converted mob: set without an expiry when its
/// brain has the memory (nothing for `None`).
pub fn copy_angry_at(
    mob: &mut super::Mob,
    angry_at: Option<crate::entity::ai::brain::memory::MemoryValue>,
) {
    let Some(value) = angry_at else {
        return;
    };
    if let Some(brain) = mob.ai.as_deref_mut().and_then(|ai| ai.brain.as_deref_mut()) {
        brain
            .memories
            .set(crate::entity::ai::brain::memory::MemoryId::AngryAt, value);
    }
}

/// Which tracker of a species [`tick_tracker`] runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackerSpec {
    /// The synched flag (`DATA_DROWNED_CONVERSION_ID`, `DATA_STRAY_CONVERSION_ID`).
    pub data_slot: &'static str,
    /// The affliction ticks before the conversion starts (600 in water, 140 in powder snow).
    pub total_affliction: i32,
    /// The conversion ticks (300).
    pub total_conversion: i32,
    /// The type it converts to.
    pub to_type: &'static str,
    /// The transform reason.
    pub reason: TransformReason,
    /// The conversion sound, when it differs from the one derived from the type pair.
    pub sound: Option<i32>,
}

/// The tracker of `species`, if it has the one `spec` names.
fn tracker_mut<'a>(
    species: &'a mut Species,
    spec: &TrackerSpec,
) -> Option<&'a mut ConversionTracker> {
    let drowning = spec.data_slot == "DATA_DROWNED_CONVERSION_ID";
    let freezing = spec.data_slot == "DATA_FROSTBITE_CONVERSION_ID";
    match species {
        Species::Zombie(data) | Species::Husk(data) => {
            if drowning {
                Some(&mut data.drowning)
            } else if freezing {
                Some(&mut data.freezing)
            } else {
                None
            }
        }
        Species::Frostbite(data) => {
            if drowning {
                Some(&mut data.zombie.drowning)
            } else {
                freezing.then_some(&mut data.zombie.freezing)
            }
        }
        Species::Drowned(data) => freezing.then_some(&mut data.zombie.freezing),
        Species::ZombieVillager(data) => freezing.then_some(&mut data.zombie.freezing),
        Species::ZombifiedPiglin(data) => freezing.then_some(&mut data.zombie.freezing),
        Species::Skeleton(data) if spec.data_slot == "DATA_STRAY_CONVERSION_ID" => {
            Some(&mut data.freezing)
        }
        _ => None,
    }
}

/// Sets the tracker's converting flag and its synched value.
fn set_converting(cx: &mut MobCtx<'_>, spec: &TrackerSpec, converting: bool) {
    if let Some(tracker) = tracker_mut(&mut cx.mob_mut().species, spec) {
        tracker.converting = converting;
    }
    let type_id = cx.type_id();
    if let Some(slot) = index(type_id, spec.data_slot) {
        cx.base_mut()
            .data
            .set_typed(type_id, slot, DataValue::Boolean(converting));
    }
}

/// `ConversionTracker.tick` of the mob in `cx` with `afflicted` (see the module
/// documentation). The mob may have left the store afterwards (it converted).
pub fn tick_tracker(cx: &mut MobCtx<'_>, spec: &TrackerSpec, afflicted: bool) {
    if !cx.is_alive() || cx.mob().mob.no_ai {
        return;
    }
    let Some(tracker) = tracker_mut(&mut cx.mob_mut().species, spec) else {
        return;
    };
    tracker.afflicted = afflicted;
    if !afflicted {
        tracker.affliction_time = -1;
        set_converting(cx, spec, false);
        return;
    }
    if tracker.converting {
        tracker.conversion_time -= 1;
        if tracker.conversion_time < 0 {
            let Some(to_type) = crate::entity::types::type_id(spec.to_type) else {
                return;
            };
            let params = ConversionParams::single(true, true).with_sound(spec.sound);
            if convert_to_with(cx, to_type, spec.reason, params, |_, _| {}).is_none()
                && cx.entity().is_some()
                && let Some(tracker) = tracker_mut(&mut cx.mob_mut().species, spec)
            {
                tracker.conversion_time = spec.total_conversion;
            }
        }
    } else {
        tracker.affliction_time += 1;
        if tracker.affliction_time >= spec.total_affliction {
            tracker.conversion_time = spec.total_conversion;
            set_converting(cx, spec, true);
        }
    }
}
