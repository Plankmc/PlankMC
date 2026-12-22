//! `minecraft:parrot` (M11d PR): the kind's state, codec, synched values, spawn, taming and
//! shoulder riding.
//!
//! **Record** ([`ParrotData`]): the tamable base's `Owner`/`Sitting` ([`TameData`]), the
//! sitting pose, the five-variant `Variant` (a legacy int codec: out-of-range ids clamp), the
//! shoulder ride cooldown, and the not-saved dance and flap state.
//!
//! **Synched** ([`sync_data`]): the tamable flags byte (bit 1 sitting pose, bit 4 tame) and
//! `DATA_VARIANT_ID`; defaults stay unset.
//!
//! **Spawn** (`Hooks::finalize`): the variant from `L.nextInt(5)`, then the ageable part
//! with an `AgeableMobGroupData(false)` (no baby roll) and `Mob`'s part. The constructor sets
//! the flying navigation up (no doors, floats) and the fire/cocoa maluses.
//!
//! **Behaviour**: seeds tame a wild parrot one in ten (events 7/6); a cookie poisons it for
//! 900 ticks and hurts it for `Float.MAX_VALUE`; a tamed owned parrot toggles sitting on
//! right-click; every 400 ticks it imitates a nearby mob's sound; its flapping bleeds the
//! fall motion; a tamed parrot may land on its owner's shoulder and rides there until the
//! player is hurt, falls, swims, sleeps or flies.

use plank_items::ItemId;
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{AgeableGroup, Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::tame::TameData;
use super::super::{Mob, MobCtx};
use super::cow::{hand_item, item_tagged};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::animal::PanicGoal;
use crate::entity::ai::goal::flying::FlyingGoal;
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::FloatGoal;
use crate::entity::ai::goal::tame::{FollowOwnerGoal, SitWhenOrderedToGoal};
use crate::entity::ai::goal::target::EntityClass;
use crate::entity::ai::{MobAi, Navigator};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// The parrot variant ids and their names, in id order (the source's enum).
pub const VARIANTS: [&str; 5] = ["red_blue", "blue", "green", "yellow_blue", "gray"];
/// `Parrot.Variant.DEFAULT`: red-blue.
pub const DEFAULT_VARIANT: i32 = 0;
/// The highest variant id.
pub const MAX_VARIANT: i32 = 4;

/// `Parrot`'s fields.
#[derive(Debug, Clone, PartialEq)]
pub struct ParrotData {
    /// `Variant` (synched `DATA_VARIANT_ID`, a legacy int codec clamped to 0..4).
    pub variant: i32,
    /// `TamableAnimal`: `Owner` and `Sitting`.
    pub tame: TameData,
    /// `setInSittingPose`: the synched sitting pose (not saved; read from `Sitting`).
    pub sitting_pose: bool,
    /// `ShoulderRidingEntity.rideCooldownCounter` (not saved).
    pub shoulder_cooldown: i32,
    /// `partyParrot` (not saved): dancing to a jukebox.
    pub party: bool,
    /// `jukebox` (not saved): the record's block, cleared when out of reach.
    pub jukebox: Option<BlockPos>,
    /// `flap` (not saved).
    pub flap: f32,
    /// `flapSpeed` (not saved).
    pub flap_speed: f32,
    /// `oFlap` (not saved).
    pub o_flap: f32,
    /// `oFlapSpeed` (not saved).
    pub o_flap_speed: f32,
    /// `flapping` (not saved; 1.0 at first).
    pub flapping: f32,
    /// `nextFlap` (not saved; 1.0 at first).
    pub next_flap: f32,
}

impl Default for ParrotData {
    fn default() -> Self {
        Self {
            variant: DEFAULT_VARIANT,
            tame: TameData::default(),
            sitting_pose: false,
            shoulder_cooldown: 0,
            party: false,
            jukebox: None,
            flap: 0.0,
            flap_speed: 0.0,
            o_flap: 0.0,
            o_flap_speed: 0.0,
            flapping: 1.0,
            next_flap: 1.0,
        }
    }
}

impl ParrotData {
    /// `readAdditionalSaveData`: the tamable base, then the clamped `Variant`; the sitting
    /// pose follows `Sitting`.
    pub fn load(&mut self, nbt: &Compound) {
        self.tame.load(nbt);
        self.sitting_pose = self.tame.sitting;
        self.variant = nbt
            .int("Variant")
            .unwrap_or(DEFAULT_VARIANT)
            .clamp(0, MAX_VARIANT);
    }

    /// `addAdditionalSaveData`: the tamable base, then `Variant`.
    pub fn save(&self, out: &mut Compound) {
        self.tame.save(out);
        out.insert("Variant", self.variant);
    }

    /// `isTame`.
    pub fn is_tame(&self) -> bool {
        self.tame.tame
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["Owner", "Sitting", "Variant"];

/// The parrot fields of `species`, if it is a parrot.
pub const fn data(species: &Species) -> Option<&ParrotData> {
    match species {
        Species::Parrot(data) => Some(data),
        _ => None,
    }
}

/// The parrot fields of `species`, mutably.
pub const fn data_mut(species: &mut Species) -> Option<&mut ParrotData> {
    match species {
        Species::Parrot(data) => Some(data),
        _ => None,
    }
}

/// Whether `species` is a parrot.
pub const fn is_parrot(species: &Species) -> bool {
    matches!(species, Species::Parrot(_))
}

/// `Parrot.Variant.byId`: the clamped id.
pub fn variant_by_id(id: i32) -> i32 {
    id.clamp(0, MAX_VARIANT)
}

/// Writes the parrot's synched values into `synched`.
pub fn sync_data(type_id: i32, data: &ParrotData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_FLAGS_ID") {
        let flags = u8::from(data.sitting_pose) | (u8::from(data.tame.tame) << 2);
        if flags == 0 {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Byte(flags));
        }
    }
    if let Some(slot) = index(type_id, "DATA_VARIANT_ID") {
        if data.variant == DEFAULT_VARIANT {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Int(data.variant));
        }
    }
}

/// The parrot hooks of the D1 dispatch.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, _type_id: i32) {
        register_goals(ai);
    }

    fn constructor_draws(&self, ai: &mut MobAi, _e: &mut crate::util::java_random::JavaRandom) {
        // `createNavigation`: a FlyingPathNavigation that opens no doors and floats.
        ai.navigation.set_can_open_doors(false);
        ai.navigation.set_can_float(true);
        // `setPathfindingMalus(FIRE_IN_NEIGHBOR/FIRE/COCOA, -1)`.
        ai.navigation.set_malus(
            crate::entity::ai::path::types::PathType::FireInNeighbor,
            -1.0,
        );
        ai.navigation
            .set_malus(crate::entity::ai::path::types::PathType::Fire, -1.0);
        ai.navigation
            .set_malus(crate::entity::ai::path::types::PathType::Cocoa, -1.0);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: Vec3,
        yaw: f32,
    ) {
        let _ = (pos, yaw);
        let variant = fin.l().next_int_bounded(5);
        if let Species::Parrot(data) = &mut fin.mob.species {
            data.variant = variant;
        }
        // `if (groupData == null) groupData = new AgeableMobGroupData(false);`
        if group.ageable.is_none() {
            group.ageable = Some(AgeableGroup {
                should_spawn_baby: false,
                ..AgeableGroup::default()
            });
        }
        fin.generic(group);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        _reason: crate::hooks::SpawnReason,
        pos: BlockPos,
        _l: &mut dyn RandomSource,
    ) -> bool {
        check_spawn_rules(world, pos)
    }

    fn pre_tick(&self, cx: &mut MobCtx<'_>) -> bool {
        // `ShoulderRidingEntity.tick` increments the ride cooldown before the living tick.
        super::super::shoulder::tick_ride_cooldown(cx);
        false
    }

    fn pre_ai_step(&self, cx: &mut MobCtx<'_>) {
        // The jukebox link drops when the block is gone or out of reach.
        let pos = cx.base().pos;
        let jukebox = data(&cx.mob().species).and_then(|data| data.jukebox);
        if let Some(jukebox) = jukebox {
            let center = Vec3::new(
                f64::from(jukebox.x) + 0.5,
                f64::from(jukebox.y) + 0.5,
                f64::from(jukebox.z) + 0.5,
            );
            let close = pos.distance_squared(center) < 3.46 * 3.46;
            let is_jukebox = crate::blocks::families::state::name(cx.world.state(jukebox))
                == "minecraft:jukebox";
            if (!close || !is_jukebox)
                && let Some(data) = parrot_of_mut(cx)
            {
                data.party = false;
                data.jukebox = None;
            }
        }
        if cx.l().next_int_bounded(400) == 0 {
            imitate_nearby_mobs(cx);
        }
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        calculate_flapping(cx);
    }

    fn move_control_tick(
        &self,
        cx: &mut MobCtx<'_>,
        moves: &mut crate::entity::ai::control::MoveControl,
        jump: &mut crate::entity::ai::control::JumpControl,
        nav_done: bool,
    ) -> bool {
        let _ = (jump, nav_done);
        // `FlyingMoveControl(mob, maxTurn 10, hoversInPlace false)`.
        crate::entity::ai::goal::flying::flying_move_tick(
            cx,
            moves,
            crate::entity::ai::goal::flying::PARROT_MAX_TURN,
        );
        true
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn is_food(&self, item: ItemId) -> bool {
        let _ = item;
        // `Parrot.isFood` is false: a parrot never breeds.
        false
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn before_hurt(
        &self,
        world: &mut dyn BlockWorld,
        id: i32,
        source: &crate::living::damage::DamageSource,
        amount: f32,
    ) -> Option<crate::living::damage::HurtOutcome> {
        let _ = (source, amount);
        // `Parrot.hurtServer`: a hurt parrot stands up.
        let entity = world.context().entities.get_mut(id)?;
        let type_id = entity.base.type_id;
        let stood_up = if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
            if let Species::Parrot(data) = &mut mob.species
                && data.tame.sitting
            {
                data.tame.sitting = false;
                data.sitting_pose = false;
                Some(data.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(data) = stood_up {
            sync_data(type_id, &data, &mut entity.base.data);
        }
        None
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn get_breed_offspring(
        &self,
        _cx: &mut MobCtx<'_>,
        _partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        // `Parrot.getBreedOffspring` is null and `canMate` is false.
        super::super::breeding::BreedOffspring::None
    }

    fn can_mate(&self, _cx: &MobCtx<'_>, _partner: i32) -> bool {
        false
    }
}

/// `registerGoals` in insertion order.
pub fn register_goals(ai: &mut MobAi) {
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(
        0,
        GoalKind::Flying(FlyingGoal::TamablePanic(PanicGoal::new(1.25))),
    );
    goals.add(0, GoalKind::Float(float));
    goals.add(
        1,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Player, 8.0)),
    );
    goals.add(2, GoalKind::SitWhenOrderedTo(SitWhenOrderedToGoal::new()));
    goals.add(
        2,
        GoalKind::FollowOwner(FollowOwnerGoal::new(1.0, 5.0, 1.0)),
    );
    goals.add(
        2,
        GoalKind::Flying(FlyingGoal::ParrotWander(
            crate::entity::ai::goal::flying::ParrotWander::new(1.0),
        )),
    );
    goals.add(
        3,
        GoalKind::Flying(FlyingGoal::LandOnShoulder(
            crate::entity::ai::goal::flying::LandOnShoulder::default(),
        )),
    );
    goals.add(
        3,
        GoalKind::Flying(FlyingGoal::FollowMob(
            crate::entity::ai::goal::flying::FollowMob::new(1.0, 3.0, 7.0),
        )),
    );
}

/// `Parrot.checkParrotSpawnRules`: a `#parrots_spawnable_on` block below and raw brightness
/// above 8.
pub fn check_spawn_rules(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    crate::blocks::families::state::in_tag(world.state(below), "minecraft:parrots_spawnable_on")
        && crate::world::light::raw_brightness(world, pos, 0) > 8
}

/// `PathfinderMob.checkSpawnRules` for the parrot: `Animal.getWalkTargetValue` at its block
/// (a grass block below values 10, else the light cost) is at least 0.
pub fn check_mob_spawn_rules(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let grass = crate::blocks::families::state::name(world.state(below)) == "minecraft:grass_block";
    let value = if grass {
        10.0
    } else {
        crate::entity::ai::random_pos::light_cost(world, pos)
    };
    value >= 0.0
}

/// `Parrot.mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    let Some(data) = parrot_of(cx).cloned() else {
        return InteractionResult::Pass;
    };
    if !data.tame.tame && item_tagged(item, "minecraft:parrot_food") {
        if let Some(eat) = sound_id("minecraft:entity.parrot.eat") {
            let a = cx.e().next_float();
            let b = cx.e().next_float();
            cx.sound(eat, 1.0, 1.0 + (a - b) * 0.2);
        }
        let tamed = cx.e().next_int(10) == 0;
        if tamed {
            tame(cx, player);
            cx.entity_event(7);
        } else {
            cx.entity_event(6);
        }
        return InteractionResult::Success(SwingSource::Server);
    }
    if item_tagged(item, "minecraft:parrot_poisonous_food") {
        if let Some(poison) = plank_data::effects::mob_effect_id("minecraft:poison") {
            let effect = crate::living::effects::MobEffectInstance::new(u32::from(poison), 900, 0);
            let id = cx.id;
            super::super::living::with_living(cx.world, id, |state, ctx| {
                crate::living::effects::add_effect(state, ctx, effect);
            });
        }
        let creative = cx
            .world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player)
            .is_some_and(|facts| facts.game_mode == plank_types::GameMode::Creative);
        if creative || !cx.base().invulnerable {
            let source = crate::living::damage::DamageSource {
                direct: Some(crate::entity::EntityRef::Player(player)),
                causing: Some(crate::entity::EntityRef::Player(player)),
                ..crate::living::damage::DamageSource::of("minecraft:player_attack")
            };
            let id = cx.id;
            cx.hurt(crate::entity::EntityRef::Stored(id), &source, f32::MAX);
        }
        return InteractionResult::Success(SwingSource::Server);
    }
    let flying = !cx.base().on_ground;
    if !flying
        && data.tame.tame
        && data
            .tame
            .is_owned_by_entity(cx, crate::entity::EntityRef::Player(player))
    {
        let type_id = cx.type_id();
        let updated = if let Some(data) = parrot_of_mut(cx) {
            data.tame.sitting = !data.tame.sitting;
            data.sitting_pose = data.tame.sitting;
            Some(data.clone())
        } else {
            None
        };
        if let Some(data) = updated {
            sync_data(type_id, &data, &mut cx.base_mut().data);
        }
        cx.mob_mut().mob.body.jumping = false;
        // The sitting toggle uses no item officially, whatever the hand holds.
        return InteractionResult::SuccessWithoutItem(SwingSource::Server);
    }
    // `super.mobInteract`: the dispatcher's animal fallback runs the breeding core (a
    // parrot's food is never breeding food, so only the age lock there can answer).
    InteractionResult::Pass
}

/// `TamableAnimal.tame(player)`: the owner set and the tame flag on.
fn tame(cx: &mut MobCtx<'_>, player: i32) {
    let uuid = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .map(|facts| facts.uuid);
    let type_id = cx.type_id();
    let updated = if let Some(data) = parrot_of_mut(cx) {
        data.tame.set_owner(uuid);
        data.tame.tame = true;
        data.sitting_pose = data.tame.sitting;
        Some(data.clone())
    } else {
        None
    };
    if let Some(data) = updated {
        sync_data(type_id, &data, &mut cx.base_mut().data);
    }
    let fact = super::super::tame::fact_of_cx(cx);
    cx.world.context().award.tamed_animal(player, &fact);
}

/// `isFood`: false for a parrot.
pub fn is_food(_item: ItemId) -> bool {
    false
}

/// Whether `item` is used up by the parrot's interaction: a `#minecraft:parrot_food`
/// taming try or the `#minecraft:parrot_poisonous_food` cookie, both `usePlayerItem`
/// paths. The caller's sitting toggle answers without the item, so it never reaches
/// this check with a used result.
pub fn uses_item(item: ItemId) -> bool {
    item_tagged(item, "minecraft:parrot_food")
        || item_tagged(item, "minecraft:parrot_poisonous_food")
}

/// `calculateFlapping`: the flap counters and the fall-motion damping.
pub fn calculate_flapping(cx: &mut MobCtx<'_>) {
    let airborne = !cx.base().on_ground;
    let passenger = cx.base().vehicle.is_some() || !cx.base().passenger_ids.is_empty();
    let motion_y = cx.base().motion.y;
    if let Some(data) = parrot_of_mut(cx) {
        data.o_flap = data.flap;
        data.o_flap_speed = data.flap_speed;
        data.flap_speed += if !airborne && !passenger { -1.0 } else { 4.0 } * 0.3;
        data.flap_speed = data.flap_speed.clamp(0.0, 1.0);
        if airborne && data.flapping < 1.0 {
            data.flapping = 1.0;
        }
        data.flapping *= 0.9;
        data.flap += data.flapping * 2.0;
    }
    if airborne && motion_y < 0.0 {
        cx.base_mut().motion.y *= 0.6;
    }
}

/// `setRecordPlayingNearby(pos, playing)`: the dance state.
pub fn set_record_playing_nearby(cx: &mut MobCtx<'_>, jukebox: BlockPos, playing: bool) {
    if let Some(data) = parrot_of_mut(cx) {
        data.jukebox = Some(jukebox);
        data.party = playing;
    }
}

/// `Parrot.isDancing`.
pub fn is_dancing(cx: &MobCtx<'_>) -> bool {
    parrot_of(cx).is_some_and(|data| data.party)
}

const MOB_SOUND_MAP: &[(&str, &str)] = &[
    ("minecraft:blaze", "minecraft:entity.parrot.imitate.blaze"),
    ("minecraft:bogged", "minecraft:entity.parrot.imitate.bogged"),
    ("minecraft:breeze", "minecraft:entity.parrot.imitate.breeze"),
    (
        "minecraft:camel_husk",
        "minecraft:entity.parrot.imitate.camel_husk",
    ),
    (
        "minecraft:cave_spider",
        "minecraft:entity.parrot.imitate.spider",
    ),
    (
        "minecraft:creaking",
        "minecraft:entity.parrot.imitate.creaking",
    ),
    (
        "minecraft:creeper",
        "minecraft:entity.parrot.imitate.creeper",
    ),
    (
        "minecraft:drowned",
        "minecraft:entity.parrot.imitate.drowned",
    ),
    (
        "minecraft:elder_guardian",
        "minecraft:entity.parrot.imitate.elder_guardian",
    ),
    (
        "minecraft:ender_dragon",
        "minecraft:entity.parrot.imitate.ender_dragon",
    ),
    (
        "minecraft:endermite",
        "minecraft:entity.parrot.imitate.endermite",
    ),
    ("minecraft:evoker", "minecraft:entity.parrot.imitate.evoker"),
    ("minecraft:ghast", "minecraft:entity.parrot.imitate.ghast"),
    (
        "minecraft:guardian",
        "minecraft:entity.parrot.imitate.guardian",
    ),
    ("minecraft:hoglin", "minecraft:entity.parrot.imitate.hoglin"),
    ("minecraft:husk", "minecraft:entity.parrot.imitate.husk"),
    (
        "minecraft:illusioner",
        "minecraft:entity.parrot.imitate.illusioner",
    ),
    (
        "minecraft:magma_cube",
        "minecraft:entity.parrot.imitate.magma_cube",
    ),
    (
        "minecraft:parched",
        "minecraft:entity.parrot.imitate.parched",
    ),
    (
        "minecraft:phantom",
        "minecraft:entity.parrot.imitate.phantom",
    ),
    ("minecraft:piglin", "minecraft:entity.parrot.imitate.piglin"),
    (
        "minecraft:piglin_brute",
        "minecraft:entity.parrot.imitate.piglin_brute",
    ),
    (
        "minecraft:pillager",
        "minecraft:entity.parrot.imitate.pillager",
    ),
    (
        "minecraft:ravager",
        "minecraft:entity.parrot.imitate.ravager",
    ),
    (
        "minecraft:shulker",
        "minecraft:entity.parrot.imitate.shulker",
    ),
    (
        "minecraft:silverfish",
        "minecraft:entity.parrot.imitate.silverfish",
    ),
    (
        "minecraft:skeleton",
        "minecraft:entity.parrot.imitate.skeleton",
    ),
    ("minecraft:slime", "minecraft:entity.parrot.imitate.slime"),
    ("minecraft:spider", "minecraft:entity.parrot.imitate.spider"),
    ("minecraft:stray", "minecraft:entity.parrot.imitate.stray"),
    ("minecraft:vex", "minecraft:entity.parrot.imitate.vex"),
    (
        "minecraft:vindicator",
        "minecraft:entity.parrot.imitate.vindicator",
    ),
    ("minecraft:warden", "minecraft:entity.parrot.imitate.warden"),
    ("minecraft:witch", "minecraft:entity.parrot.imitate.witch"),
    ("minecraft:wither", "minecraft:entity.parrot.imitate.wither"),
    (
        "minecraft:wither_skeleton",
        "minecraft:entity.parrot.imitate.wither_skeleton",
    ),
    ("minecraft:zoglin", "minecraft:entity.parrot.imitate.zoglin"),
    ("minecraft:zombie", "minecraft:entity.parrot.imitate.zombie"),
    (
        "minecraft:zombie_horse",
        "minecraft:entity.parrot.imitate.zombie_horse",
    ),
    (
        "minecraft:zombie_nautilus",
        "minecraft:entity.parrot.imitate.zombie_nautilus",
    ),
    (
        "minecraft:zombie_villager",
        "minecraft:entity.parrot.imitate.zombie_villager",
    ),
];

/// The imitated sound of an entity type name (`MOB_SOUND_MAP`), `None` for a type outside it.
#[allow(clippy::too_many_lines, reason = "one entry per imitated mob")]
pub fn imitated_sound(type_name: &str) -> Option<&'static str> {
    if let Some((_, sound)) = MOB_SOUND_MAP.iter().find(|(name, _)| *name == type_name) {
        return Some(*sound);
    }
    let in_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    match type_name {
        // 26.3 maps the happy ghast to the empty sound; 26.4 dropped the entry.
        "minecraft:happy_ghast" => (!in_26_4).then_some("minecraft:intentionally_empty"),
        // 26.4 added frostbite.
        "minecraft:frostbite" => in_26_4.then_some("minecraft:entity.parrot.imitate.frostbite"),
        _ => None,
    }
}

/// `PARROT_CAN_IMITATE_SOUND`: the mob has an imitated sound and, in 26.4, is not silent (26.3
/// checks the silence after the pick instead).
fn can_imitate(facts: &crate::entity::ai::LivingFacts) -> bool {
    let named = crate::entity::types::type_name(facts.type_id)
        .is_some_and(|name| imitated_sound(name).is_some());
    named && (plank_data::game_data::current() != plank_data::GameVersion::V26_4 || !facts.silent)
}

/// `imitateNearbyMobs`: half the time, a random nearby mob in the imitation map has its sound
/// played at 0.7 volume with the parrot pitch.
pub fn imitate_nearby_mobs(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() || cx.base().silent {
        return;
    }
    if cx.l().next_int_bounded(2) != 0 {
        return;
    }
    let bbox = cx.base().bounding_box();
    let area = [
        bbox[0] - 20.0,
        bbox[1] - 20.0,
        bbox[2] - 20.0,
        bbox[3] + 20.0,
        bbox[4] + 20.0,
        bbox[5] + 20.0,
    ];
    let own = cx.id;
    let mobs = cx.living_in(&area, &mut |facts| {
        !matches!(facts.entity, crate::entity::EntityRef::Stored(id) if id == own)
            && can_imitate(facts)
    });
    if mobs.is_empty() {
        return;
    }
    // Every draw of `imitateNearbyMobs` is `level.getRandom()`: the roll, the pick and the
    // pitch (`getPitch`).
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pick = cx
        .l()
        .next_int_bounded(i32::try_from(mobs.len()).unwrap_or(1)) as usize;
    let chosen = mobs[pick];
    // 26.3 checks the silence of the picked mob after the pick; 26.4 filters the list first.
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 && chosen.silent {
        return;
    }
    let name = crate::entity::types::type_name(chosen.type_id).unwrap_or("");
    // The pitch draws happen before the sound is resolved, as in vanilla.
    let a = cx.l().next_float();
    let b = cx.l().next_float();
    let pitch = (a - b) * 0.2 + 1.0;
    let Some(sound) = imitated_sound(name).and_then(sound_id) else {
        return;
    };
    cx.sound(sound, 0.7, pitch);
}

/// The parrot's sound events.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let _ = mob;
    MobSoundSet {
        ambient: sound_id("minecraft:entity.parrot.ambient"),
        hurt: sound_id("minecraft:entity.parrot.hurt"),
        death: sound_id("minecraft:entity.parrot.death"),
        step: sound_id("minecraft:entity.parrot.step"),
    }
}

/// `Parrot.getPitch`: `(a − b) × 0.2 + 1` from two draws.
pub fn pitch(random: &mut crate::util::java_random::JavaRandom) -> f32 {
    (random.next_float() - random.next_float()) * 0.2 + 1.0
}

/// `Parrot.getAmbient`: not peaceful and one draw in 1,000 picks a random entry of the
/// imitation map, else the ordinary ambient. The Java map's iteration order follows the
/// identity hash codes of its keys (not stable between runs), so the data's order stands in
/// for it.
pub fn ambient_sound(
    random: &mut crate::util::java_random::JavaRandom,
    peaceful: bool,
) -> Option<u32> {
    if !peaceful && random.next_int(1000) == 0 {
        let mut keys: Vec<&str> = MOB_SOUND_MAP.iter().map(|(name, _)| *name).collect();
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
            keys.push("minecraft:frostbite");
        } else {
            keys.push("minecraft:happy_ghast");
        }
        let bound = i32::try_from(keys.len()).unwrap_or(i32::MAX);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pick = random.next_int(bound) as usize;
        return imitated_sound(keys[pick]).and_then(sound_id);
    }
    sound_id("minecraft:entity.parrot.ambient")
}

/// `Parrot.imitateNearbyMobs` over a mob list `(type_id, silent)` collected by the caller in
/// level order: half the time, a random one plays its imitation at 0.7 volume with the
/// parrot pitch. `None` when nothing plays (the caller then plays the ambient).
pub fn imitate_mobs_sound(
    random: &mut crate::util::java_random::JavaRandom,
    mobs: &[(i32, bool)],
) -> Option<(u32, f32, f32)> {
    if random.next_int(2) != 0 || mobs.is_empty() {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pick = random.next_int(i32::try_from(mobs.len()).unwrap_or(1)) as usize;
    let (type_id, silent) = mobs[pick];
    if silent {
        return None;
    }
    let name = crate::entity::types::type_name(type_id)?;
    let sound = imitated_sound(name)?;
    let pitch = pitch(random);
    sound_id(sound).map(|sound| (sound, 0.7, pitch))
}

/// The parrot fields of `cx`.
fn parrot_of<'a>(cx: &'a MobCtx<'_>) -> Option<&'a ParrotData> {
    data(&cx.mob().species)
}

/// The parrot fields of `cx`, mutable.
fn parrot_of_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut ParrotData> {
    data_mut(&mut cx.mob_mut().species)
}

#[cfg(test)]
#[path = "parrot/tests.rs"]
mod tests;
