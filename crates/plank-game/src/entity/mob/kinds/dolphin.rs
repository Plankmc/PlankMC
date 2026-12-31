//! `minecraft:dolphin` (M11d DM): the species data, the air and moistness, the goals and the
//! grace it gives the players it swims with.
//!
//! **Record** ([`DolphinData`]): `GotFish` and `Moistness` (the synched pair saved); the
//! treasure position is a field only. The shared ageable state keeps `Age`, `AgeLocked` and
//! `ForcedAge`, and the air supply is the base living field, 4800 at construction
//! ([`MAX_AIR`]).
//!
//! **Synched values** ([`sync_data`]): `GOT_FISH` (a bool) and `MOISTNESS_LEVEL` (an int);
//! their defaults (false and 2400) stay unset.
//!
//! **Air and moistness** ([`tick_moistness`]): the air runs down under water like a land
//! mob's and comes back whole in one tick ([`super::super::air`]); out of water nothing is
//! taken from it. Without AI the air stays full and nothing else happens. Otherwise, after
//! the living tick, in water or rain the moistness is 2400; otherwise it drops by one, a dry out of 1
//! at zero, and on the ground the mob is kicked up: two `E.nextFloat` impulses and a yaw
//! draw in vanilla's order, then off the ground.
//!
//! **Spawn** (`Hooks::check_spawn_rules`): `AgeableWaterCreature`'s surface rule (sea level
//! minus 13 to sea level, water below and a water block above). Its registered placement is
//! in water with the motion-blocking heightmap.
//!
//! **Interact** ([`interact`]): a fish in hand plays the eat sound and either grows a baby up
//! or sets `GotFish`.
//!
//! Out of scope, recorded as known differences: the item-playing goals, following a ridden
//! boat or nautilus, and the dolphin's own `travelInWater`.

use plank_items::ItemId;
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::breeding;
use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{AgeableGroup, Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::d1;
use crate::entity::ai::goal::{
    Flags, GoalKind, JUMP, LOOK, MOVE, combat, look, movement, reduced_tick_delay, target,
};
use crate::entity::ai::navigation::{closer_to_center_than, water_at};
use crate::entity::ai::path::types::{PathMode, is_pathfindable};
use crate::entity::ai::{AiCx, MobAi, random_pos};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::players::PlayerChange;
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::effects::MobEffectInstance;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// `Dolphin.TOTAL_AIR_SUPPLY`.
pub const MAX_AIR: i32 = 4800;
/// `Dolphin.TOTAL_MOISTNESS_LEVEL`.
pub const MAX_MOISTNESS: i32 = 2400;
/// `Dolphin.BABY_SCALE`.
pub const BABY_SCALE: f32 = 0.65;
/// `Dolphin.BABY_DIMENSIONS`'s eye height (the type's 0.3 scaled, then set).
pub const BABY_EYE_HEIGHT: f32 = 0.093_75;
/// `Dolphin.getMaxHeadXRot()` and `getMaxHeadYRot()`.
pub const MAX_HEAD_ROT: f32 = 1.0;

/// `Dolphin`'s fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DolphinData {
    /// `GotFish`: a fish is held.
    pub got_fish: bool,
    /// `Moistness`: out of water for too long dries it out.
    pub moistness: i32,
    /// `treasurePos`: where the treasure search sends it (not saved).
    pub treasure_pos: Option<BlockPos>,
}

impl Default for DolphinData {
    fn default() -> Self {
        Self {
            got_fish: false,
            moistness: MAX_MOISTNESS,
            treasure_pos: None,
        }
    }
}

impl DolphinData {
    /// `readAdditionalSaveData`: `GotFish` and `Moistness`.
    pub fn load(&mut self, nbt: &Compound) {
        self.got_fish = nbt.boolean("GotFish").unwrap_or(false);
        self.moistness = nbt.int("Moistness").unwrap_or(MAX_MOISTNESS);
    }

    /// `addAdditionalSaveData`: `GotFish` and `Moistness`, always.
    pub fn save(&self, out: &mut Compound) {
        out.insert("GotFish", self.got_fish);
        out.insert("Moistness", self.moistness);
    }
}

/// `Dolphin`'s hooks: DM overrides only the hooks it implements.
pub struct Hooks;

impl d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        _pos: Vec3,
        _yaw: f32,
    ) {
        // `AgeableMobGroupData(0.1F)` when the caller has none, then the ageable and `Mob`
        // parts.
        group
            .ageable
            .get_or_insert(AgeableGroup {
                baby_chance: 0.1,
                ..AgeableGroup::default()
            })
            .baby_chance = 0.1;
        fin.ageable(group);
        fin.mob_part();
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        _reason: SpawnReason,
        pos: BlockPos,
        _l: &mut dyn RandomSource,
    ) -> bool {
        check_spawn_rules(world, pos)
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        tick_moistness(cx);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn can_attack(&self, cx: &MobCtx<'_>, target: &crate::entity::ai::LivingFacts) -> bool {
        // `Dolphin.canAttack`: never as a baby.
        !cx.mob().is_baby() && crate::entity::ai::targeting::can_attack(cx, target)
    }

    fn max_head_yaw(&self, _mob: &Mob) -> f32 {
        MAX_HEAD_ROT
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["GotFish", "Moistness"];

/// Writes a dolphin's synched values into `data`: the defaults stay unset.
pub fn sync_data(type_id: i32, dolphin: &DolphinData, data: &mut SynchedData) {
    if let Some(slot) = index(type_id, "GOT_FISH") {
        if dolphin.got_fish {
            data.set_typed(type_id, slot, DataValue::Boolean(true));
        } else {
            data.reset(slot);
        }
    }
    if let Some(slot) = index(type_id, "MOISTNESS_LEVEL") {
        if dolphin.moistness == MAX_MOISTNESS {
            data.reset(slot);
        } else {
            data.set_typed(type_id, slot, DataValue::Int(dolphin.moistness));
        }
    }
}

/// The dolphin fields of a species, if it is one.
fn dolphin(species: &Species) -> Option<&DolphinData> {
    match species {
        Species::Dolphin(data) => Some(data),
        _ => None,
    }
}

/// The dolphin fields of a species, mutable.
fn dolphin_mut(species: &mut Species) -> Option<&mut DolphinData> {
    match species {
        Species::Dolphin(data) => Some(data),
        _ => None,
    }
}

/// `Dolphin.setGotFish` and `setMoisntessLevel`: the field and its synched value.
fn update(cx: &mut MobCtx<'_>, change: impl FnOnce(&mut DolphinData)) {
    let type_id = cx.type_id();
    let Some(entity) = cx.world.context().entities.get_mut(cx.id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Some(data) = dolphin_mut(&mut mob.species) else {
        return;
    };
    change(data);
    sync_data(type_id, data, &mut entity.base.data);
}

/// `Dolphin.tick`'s moistness part after the living tick (see the module documentation).
pub fn tick_moistness(cx: &mut MobCtx<'_>) {
    // Without AI the air stays full and the moistness stands still.
    if cx.mob().mob.no_ai {
        if cx.base().air != MAX_AIR {
            cx.base_mut().air = MAX_AIR;
            let type_id = cx.base().type_id;
            if let Some(slot) = index(type_id, "DATA_AIR_SUPPLY_ID") {
                cx.base_mut().data.set(slot, DataValue::Int(MAX_AIR));
            }
        }
        return;
    }
    let in_water = cx.base().physics.in_water;
    let pos = cx.base().block_pos();
    let in_water_or_rain = in_water || crate::world::weather::is_raining_at(cx.world.as_dyn(), pos);
    if in_water_or_rain {
        update(cx, |data| data.moistness = MAX_MOISTNESS);
        return;
    }
    let moistness = dolphin(&cx.mob().species).map_or(MAX_MOISTNESS, |data| data.moistness) - 1;
    update(cx, |data| data.moistness = moistness);
    if moistness <= 0 {
        let id = cx.id;
        super::super::living::hurt_stored(
            cx.world,
            id,
            &crate::living::damage::DamageSource::of("minecraft:dry_out"),
            1.0,
        );
    }
    if cx.base().on_ground {
        let random = cx.e();
        let x = (random.next_float() * 2.0 - 1.0) * 0.2;
        let z = (random.next_float() * 2.0 - 1.0) * 0.2;
        let yaw = random.next_float() * 360.0;
        let base = cx.base_mut();
        base.motion = Vec3::new(
            base.motion.x + f64::from(x),
            0.5,
            base.motion.z + f64::from(z),
        );
        base.yaw = yaw;
        base.on_ground = false;
        base.needs_sync = true;
    }
}

/// `Dolphin.mobInteract`: a fish feeds it (a baby grows up, an adult holds it).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if !is_food(item) {
        return InteractionResult::Pass;
    }
    if let Some(sound) = sound_id("minecraft:entity.dolphin.eat") {
        cx.sound(sound, 1.0, 1.0);
    }
    cx.consume_held();
    if breeding::can_age_up(cx.mob()) {
        let age = breeding::age(cx.mob());
        breeding::age_up(cx, breeding::speed_up_seconds_when_feeding(-age), true);
    } else {
        update(cx, |data| data.got_fish = true);
    }
    InteractionResult::Success(SwingSource::Client)
}

/// `Dolphin.isFood`: `#minecraft:fishes`.
pub fn is_food(item: ItemId) -> bool {
    super::cow::item_tagged(item, "minecraft:fishes")
}

/// The mob's sound events. `Dolphin.getAmbientSound` switches between the water and the air
/// ambient by `isInWater`, a fact of the entity base that the hook does not receive; the
/// water ambient is the one returned (the dolphin lives in water).
pub fn sounds(_mob: &Mob) -> MobSoundSet {
    MobSoundSet {
        ambient: sound_id("minecraft:entity.dolphin.ambient_water"),
        hurt: sound_id("minecraft:entity.dolphin.hurt"),
        death: sound_id("minecraft:entity.dolphin.death"),
        step: None,
    }
}

/// `AgeableWaterCreature.checkSurfaceAgeableWaterCreatureSpawnRules`: from 13 below the sea
/// level up to it, water below and a plain water block above.
pub fn check_spawn_rules(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let sea = world.context_ref().environment.sea_level;
    if pos.y < sea - 13 || pos.y > sea {
        return false;
    }
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    crate::fluids::state::fluid_state(world.state(below)).is_water()
        && crate::blocks::families::state::name(world.state(above)) == "minecraft:water"
}

/// The grace a dolphin gives a player: 100 ticks of `dolphins_grace` from it.
pub fn give_grace(cx: &mut MobCtx<'_>, player: i32) {
    let Some(effect) = plank_data::effects::mob_effect_id("minecraft:dolphins_grace") else {
        return;
    };
    let effect = MobEffectInstance::new(u32::from(effect), 100, 0);
    let source = Some(crate::entity::EntityRef::Stored(cx.id));
    let (world, players) = (&mut *cx.world, &mut *cx.players);
    players.apply(world, player, PlayerChange::AddEffect { effect, source });
}

// =============================================================================================
// Goals
// =============================================================================================

/// The dolphin's own goals, dispatched through [`GoalKind::Dolphin`].
#[derive(Debug, Clone, PartialEq)]
pub enum DolphinGoal {
    /// `BreathAirGoal`.
    BreathAir,
    /// `TryFindLiquidGoal` with `#minecraft:dolphin_tries_to_find`.
    TryFindLiquid,
    /// `Dolphin.DolphinSwimToTreasureGoal`.
    SwimToTreasure {
        /// `stuck`: no treasure was found or the path gave up.
        stuck: bool,
    },
    /// `Dolphin.DolphinSwimWithPlayerGoal`.
    SwimWithPlayer {
        /// `speedModifier`.
        speed: f64,
        /// The player it swims with.
        player: Option<i32>,
    },
    /// `Dolphin.MoveToItemGoal`.
    MoveToItem {
        /// `cooldown`: the next tick it may start.
        cooldown: i32,
    },
    /// `Dolphin.PlayWithItemsGoal`.
    PlayWithItems,
    /// `FollowPlayerRiddenEntityGoal` for a ridden boat or nautilus.
    FollowRidden {
        /// The boat variant (else the nautilus).
        boat: bool,
        /// The player it follows.
        following: Option<i32>,
    },
    /// `RandomSwimmingGoal`.
    RandomSwim {
        /// `speedModifier`.
        speed: f64,
        /// `interval`.
        interval: i32,
        /// `wantedX`, `wantedY`, `wantedZ`.
        wanted: Vec3,
    },
    /// `DolphinJumpGoal`.
    Jump {
        /// The reduced interval.
        interval: i32,
        /// `breached`.
        breached: bool,
    },
}

impl DolphinGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::BreathAir
            | Self::TryFindLiquid
            | Self::SwimToTreasure { .. }
            | Self::SwimWithPlayer { .. }
            | Self::RandomSwim { .. }
            | Self::FollowRidden { .. } => MOVE | LOOK,
            Self::MoveToItem { .. } => MOVE,
            Self::PlayWithItems => 0,
            Self::Jump { .. } => JUMP,
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::BreathAir => "BreathAirGoal",
            Self::TryFindLiquid => "TryFindLiquidGoal",
            Self::SwimToTreasure { .. } => "DolphinSwimToTreasureGoal",
            Self::SwimWithPlayer { .. } => "DolphinSwimWithPlayerGoal",
            Self::RandomSwim { .. } => "RandomSwimmingGoal",
            Self::MoveToItem { .. } => "MoveToItemGoal",
            Self::PlayWithItems => "PlayWithItemsGoal",
            Self::FollowRidden { .. } => "FollowPlayerRiddenEntityGoal",
            Self::Jump { .. } => "DolphinJumpGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::BreathAir => cx.mob.base().air < 140,
            Self::TryFindLiquid => {
                let pos = cx.mob.base().block_pos();
                cx.mob.base().on_ground && !in_dolphin_tries_to_find(cx.mob.world.as_dyn(), pos)
            }
            Self::SwimToTreasure { .. } => {
                dolphin(&cx.mob.mob().species).is_some_and(|data| data.got_fish)
                    && cx.mob.base().air >= 100
            }
            Self::SwimWithPlayer { player, .. } => {
                // `getNearestPlayer(SWIM_WITH_PLAYER_TARGETING, this)` and then
                // `player.isSwimming()`: a sprinting player on dry land never starts it.
                let nearest = nearest_player(cx.mob);
                *player = nearest;
                nearest.is_some_and(|player| {
                    player_is_swimming(cx.mob, player)
                        && cx.mob.mob().mob.target != Some(crate::entity::EntityRef::Player(player))
                })
            }
            Self::RandomSwim {
                interval, wanted, ..
            } => {
                if cx.mob.mob().mob.body.no_action_time >= 100 {
                    return false;
                }
                let bound = crate::entity::ai::goal::reduced_tick_delay(*interval);
                if cx.mob.e().next_int(bound) != 0 {
                    return false;
                }
                let pos = crate::entity::ai::random_pos::default_pos(cx.mob, &*cx.nav, 10, 7);
                match pos {
                    Some(pos) => {
                        *wanted = pos;
                        true
                    }
                    None => false,
                }
            }
            Self::MoveToItem { cooldown } => {
                if *cooldown > cx.mob.base().tick_count {
                    return false;
                }
                !nearby_items(cx).is_empty()
            }
            Self::PlayWithItems => has_held_item(cx.mob),
            // `hasMovedHorizontallyRecently` is a player fact the port does not expose.
            Self::FollowRidden { .. } => false,
            Self::Jump { interval, .. } => {
                let roll = cx.mob.e().next_int(*interval);
                if roll != 0 {
                    return false;
                }
                jump_path_is_clear(cx)
            }
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::BreathAir => cx.mob.base().air < 140,
            Self::TryFindLiquid | Self::FollowRidden { .. } => false,
            Self::SwimToTreasure { stuck } => {
                let pos = dolphin(&cx.mob.mob().species).and_then(|data| data.treasure_pos);
                pos.is_some_and(|treasure| {
                    !closer_than_center(treasure, cx.mob.base().pos, 4.0)
                        && !*stuck
                        && cx.mob.base().air >= 100
                })
            }
            Self::SwimWithPlayer { player, .. } => player.is_some_and(|player| {
                player_is_swimming(cx.mob, player) && player_distance_sqr(cx.mob, player) < 256.0
            }),
            Self::RandomSwim { .. } => !cx.nav.is_done(),
            // The default `Goal.canContinueToUse` is `canUse` (no extra draw here).
            Self::MoveToItem { .. } => true,
            Self::PlayWithItems => has_held_item(cx.mob),
            Self::Jump { .. } => {
                let motion = cx.mob.base().motion;
                let pitch = cx.mob.base().pitch;
                let in_water = cx.mob.base().physics.in_water;
                (motion.y * motion.y >= 0.03 || pitch == 0.0 || pitch.abs() >= 10.0 || !in_water)
                    && !cx.mob.base().on_ground
            }
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        !matches!(
            self,
            Self::BreathAir | Self::SwimToTreasure { .. } | Self::Jump { .. }
        )
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::BreathAir => {
                cx.nav.stop();
                find_air_position(cx);
            }
            Self::TryFindLiquid => {
                let pos = cx.mob.base().block_pos();
                if let Some(found) = find_liquid(cx.mob.world.as_dyn(), pos) {
                    cx.moves.set_wanted_position(
                        f64::from(found.x),
                        f64::from(found.y),
                        f64::from(found.z),
                        1.0,
                    );
                }
            }
            Self::SwimToTreasure { stuck } => {
                *stuck = false;
                cx.nav.stop();
                let pos = cx.mob.base().block_pos();
                let treasure = cx.mob.world.find_nearest_dolphin_structure(pos);
                if treasure.is_some() {
                    let type_id = cx.mob.type_id();
                    let id = cx.mob.id;
                    if let Some(entity) = cx.mob.world.context().entities.get_mut(id)
                        && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
                        && let Some(data) = dolphin_mut(&mut mob.species)
                    {
                        data.treasure_pos = treasure;
                        sync_data(type_id, data, &mut entity.base.data);
                    }
                    cx.mob.entity_event(38);
                } else {
                    *stuck = true;
                }
            }
            Self::SwimWithPlayer { player, .. } => {
                if let Some(player) = *player {
                    give_grace(cx.mob, player);
                }
            }
            Self::MoveToItem { cooldown } => {
                let items = nearby_items(cx);
                if let Some(first) = items.first() {
                    let target = crate::entity::EntityRef::Stored(*first);
                    cx.nav.move_to_entity(cx.mob, target, 1.2);
                    if let Some(sound) = sound_id("minecraft:entity.dolphin.play") {
                        cx.mob.sound(sound, 1.0, 1.0);
                    }
                }
                *cooldown = 0;
            }
            Self::PlayWithItems | Self::FollowRidden { .. } => {}
            Self::RandomSwim { wanted, speed, .. } => {
                let Vec3 { x, y, z } = *wanted;
                cx.nav.move_to_pos(cx.mob, x, y, z, *speed);
            }
            Self::Jump { breached, .. } => {
                let motion = cx.mob.base().motion;
                let (step_x, step_z) = nearest_horizontal(motion);
                *breached = false;
                let base = cx.mob.base_mut();
                base.motion = Vec3::new(
                    base.motion.x + f64::from(step_x) * 0.6,
                    base.motion.y + 0.7,
                    base.motion.z + f64::from(step_z) * 0.6,
                );
                cx.nav.stop();
            }
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::SwimToTreasure { stuck } => {
                let treasure = dolphin(&cx.mob.mob().species).and_then(|data| data.treasure_pos);
                let close =
                    treasure.is_some_and(|pos| closer_than_center(pos, cx.mob.base().pos, 4.0));
                if treasure.is_none() || close || *stuck {
                    let type_id = cx.mob.type_id();
                    let id = cx.mob.id;
                    if let Some(entity) = cx.mob.world.context().entities.get_mut(id)
                        && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
                        && let Some(data) = dolphin_mut(&mut mob.species)
                    {
                        data.got_fish = false;
                        sync_data(type_id, data, &mut entity.base.data);
                    }
                }
            }
            Self::SwimWithPlayer { player, .. } => {
                *player = None;
                cx.nav.stop();
            }
            Self::MoveToItem { cooldown } => {
                if drop_item(cx.mob) {
                    *cooldown = cx.mob.base().tick_count + cx.mob.e().next_int(100);
                }
            }
            Self::PlayWithItems => {
                drop_item(cx.mob);
            }
            Self::FollowRidden { following, .. } => *following = None,
            Self::RandomSwim { .. } => cx.nav.stop(),
            Self::Jump { .. } => cx.mob.base_mut().pitch = 0.0,
            Self::BreathAir | Self::TryFindLiquid => {}
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::BreathAir => find_air_position(cx),
            Self::SwimToTreasure { stuck } => {
                let treasure = dolphin(&cx.mob.mob().species).and_then(|data| data.treasure_pos);
                if let Some(treasure) = treasure
                    && swim_towards_treasure(cx, treasure)
                {
                    *stuck = true;
                }
            }
            Self::TryFindLiquid | Self::FollowRidden { .. } => {}
            Self::SwimWithPlayer { player, speed } => {
                let Some(player) = *player else {
                    return;
                };
                let pos = player_facts(cx.mob, player).map(|facts| facts.feet);
                if let Some(pos) = pos {
                    let head_y = crate::entity::mob::kinds::max_head_yaw(cx.mob.mob());
                    cx.look
                        .set_look_at(pos.x, pos.y, pos.z, head_y + 20.0, MAX_HEAD_ROT);
                }
                if player_distance_sqr(cx.mob, player) < 6.25 {
                    cx.nav.stop();
                } else {
                    let target = crate::entity::EntityRef::Player(player);
                    cx.nav.move_to_entity(cx.mob, target, *speed);
                }
                if player_is_swimming(cx.mob, player) && cx.mob.l().next_int_bounded(6) == 0 {
                    give_grace(cx.mob, player);
                }
            }
            Self::RandomSwim { wanted, speed, .. } => {
                let Vec3 { x, y, z } = *wanted;
                let _ = (x, y, z, speed);
            }
            Self::MoveToItem { .. } => {
                let items = nearby_items(cx);
                if let Some(first) = items.first() {
                    let target = crate::entity::EntityRef::Stored(*first);
                    cx.nav.move_to_entity(cx.mob, target, 1.2);
                }
            }
            Self::PlayWithItems => {
                drop_item(cx.mob);
            }
            Self::Jump { breached, .. } => {
                let pos = cx.mob.base().block_pos();
                let in_water =
                    crate::fluids::state::fluid_state(cx.mob.world.state(pos)).is_water();
                let already = *breached;
                if !already {
                    *breached = in_water;
                }
                if *breached
                    && !already
                    && let Some(sound) = sound_id("minecraft:entity.dolphin.jump")
                {
                    cx.mob.sound(sound, 1.0, 1.0);
                }
                let motion = cx.mob.base().motion;
                let pitch = cx.mob.base().pitch;
                if motion.y * motion.y < 0.03 && pitch != 0.0 {
                    cx.mob.base_mut().pitch = pitch + (0.0 - pitch) * 0.2;
                } else if (motion.x * motion.x + motion.y * motion.y + motion.z * motion.z).sqrt()
                    > 1.0e-5
                {
                    let horizontal = (motion.x * motion.x + motion.z * motion.z).sqrt();
                    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
                    let rotation = (crate::util::mth::atan2(-motion.y, horizontal) * 180.0
                        / std::f64::consts::PI) as f32;
                    cx.mob.base_mut().pitch = rotation;
                }
            }
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::BreathAir | Self::Jump { .. })
    }
}

/// `registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, _type_id: i32) {
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Dolphin(DolphinGoal::BreathAir));
    goals.add(0, GoalKind::Dolphin(DolphinGoal::TryFindLiquid));
    goals.add(
        1,
        GoalKind::Dolphin(DolphinGoal::SwimToTreasure { stuck: false }),
    );
    goals.add(
        2,
        GoalKind::Dolphin(DolphinGoal::SwimWithPlayer {
            speed: 4.0,
            player: None,
        }),
    );
    goals.add(
        4,
        GoalKind::Dolphin(DolphinGoal::RandomSwim {
            speed: 1.0,
            interval: 10,
            wanted: Vec3::ZERO,
        }),
    );
    goals.add(
        4,
        GoalKind::RandomLookAround(look::RandomLookAroundGoal::default()),
    );
    goals.add(
        5,
        GoalKind::LookAtPlayer(look::LookAtPlayerGoal::new(
            target::EntityClass::Player,
            6.0,
        )),
    );
    goals.add(
        5,
        GoalKind::Dolphin(DolphinGoal::Jump {
            interval: crate::entity::ai::goal::reduced_tick_delay(10),
            breached: false,
        }),
    );
    goals.add(
        6,
        GoalKind::MeleeAttack(combat::MeleeAttackGoal::new(
            combat::MeleeKind::Plain,
            1.2,
            true,
        )),
    );
    goals.add(
        7,
        GoalKind::Dolphin(DolphinGoal::MoveToItem { cooldown: 0 }),
    );
    goals.add(8, GoalKind::Dolphin(DolphinGoal::PlayWithItems));
    goals.add(
        8,
        GoalKind::Dolphin(DolphinGoal::FollowRidden {
            boat: true,
            following: None,
        }),
    );
    goals.add(
        8,
        GoalKind::Dolphin(DolphinGoal::FollowRidden {
            boat: false,
            following: None,
        }),
    );
    goals.add(
        9,
        GoalKind::AvoidEntity(movement::AvoidEntityGoal::new(
            target::EntityClass::Guardian,
            8.0,
            1.0,
            1.0,
        )),
    );
    ai.targets.add(
        1,
        GoalKind::HurtByTarget(
            target::HurtByTargetGoal::new(vec![target::EntityClass::Guardian])
                .alert_others(Vec::new()),
        ),
    );
}

// =============================================================================================
// Goal helpers
// =============================================================================================

/// The item entities within 8 blocks the dolphin may pick up: no pickup delay, alive and in
/// water (`Dolphin.ALLOWED_ITEMS`).
fn nearby_items(cx: &AiCx<'_, '_>) -> Vec<i32> {
    let aabb =
        crate::entity::ai::goal::target::inflate(cx.mob.base().bounding_box(), 8.0, 8.0, 8.0);
    let entities = &cx.mob.world.context_ref().entities;
    entities
        .query(&aabb, |_| true)
        .into_iter()
        .filter_map(|entry| match entry {
            crate::entity::index::IndexEntry::Entity(id) => Some(id),
            crate::entity::index::IndexEntry::Player(_) => None,
        })
        .filter(|id| {
            entities.get(*id).is_some_and(|entity| {
                entity.base.is_alive()
                    && entity.base.physics.in_water
                    && matches!(
                        &entity.kind,
                        crate::entity::EntityKind::Item(item) if item.pickup_delay == 0
                    )
            })
        })
        .collect()
}

/// Whether the dolphin holds an item in its main hand.
fn has_held_item(mob: &MobCtx<'_>) -> bool {
    !mob.mob()
        .mob
        .equipment
        .get(plank_items::components::equippable::EquipmentSlot::Mainhand)
        .is_empty()
}

/// `Dolphin.ItemGoal.dropItem`: take the main hand and throw it; whether there was one.
fn drop_item(cx: &mut MobCtx<'_>) -> bool {
    let stack = super::super::pickup::replace_item_slot(
        cx,
        plank_items::components::equippable::EquipmentSlot::Mainhand,
        plank_items::ItemStack::EMPTY,
    );
    if stack.is_empty() {
        return false;
    }
    throw_item(cx, stack);
    true
}

/// `Dolphin.ItemGoal.drop`: a new item entity at the dolphin's eye minus 0.3, pickup delay 40,
/// thrown by it, with its motion from the yaw and pitch and two `E` draws (`dir`, `pow2`).
fn throw_item(cx: &mut MobCtx<'_>, stack: plank_items::ItemStack) {
    use std::f32::consts::{PI, TAU};

    let pos = cx.base().pos;
    let eye = cx.eye_pos().y;
    let yaw = cx.base().yaw;
    let pitch = cx.base().pitch;
    let thrower = cx.base().uuid;
    let context = cx.world.context();
    let id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = crate::util::uuid::insecure_uuid(random);
    let item_yaw = crate::entity::item::constructor_yaw(random);
    // The constructor's default motion draws happen before the override.
    let _ = crate::entity::item::default_motion(random);
    let dir = random.next_float() * TAU;
    let pow2 = 0.02 * random.next_float();
    let yaw_rad = yaw * (PI / 180.0);
    let pitch_rad = pitch * (PI / 180.0);
    let motion = [
        f64::from(
            0.3 * -crate::util::mth::sin(yaw_rad) * crate::util::mth::cos(pitch_rad)
                + crate::util::mth::cos(dir) * pow2,
        ),
        f64::from(0.3 * crate::util::mth::sin(pitch_rad) * 1.5),
        f64::from(
            0.3 * crate::util::mth::cos(yaw_rad) * crate::util::mth::cos(pitch_rad)
                + crate::util::mth::sin(dir) * pow2,
        ),
    ];
    let spec = crate::entity::item::SpawnSpec {
        pos: [pos.x, eye - 0.3, pos.z],
        motion,
        pickup_delay: 40,
        thrower: Some(thrower),
    };
    let entity = crate::entity::item::new_entity(id, uuid, stack, &spec, item_yaw);
    crate::entity::add_fresh_entity(cx.world, entity);
}

/// `getNearestPlayer(SWIM_WITH_PLAYER_TARGETING, this)`: the nearest living non-spectator
/// player within its 10-block range (line of sight ignored).
fn nearest_player(mob: &mut MobCtx<'_>) -> Option<i32> {
    let pos = mob.base().pos;
    let mut best: Option<(i32, f64)> = None;
    for facts in mob.world.players() {
        if !facts.alive || facts.spectator {
            continue;
        }
        let dx = facts.feet.x - pos.x;
        let dy = facts.feet.y - pos.y;
        let dz = facts.feet.z - pos.z;
        let distance = dx * dx + dy * dy + dz * dz;
        if distance > 100.0 {
            continue;
        }
        if best.is_none_or(|(_, best)| distance < best) {
            best = Some((facts.entity_id, distance));
        }
    }
    best.map(|(id, _)| id)
}

/// Whether the player `id` is swimming (`Player.isSwimming`, the pose flag the application
/// tracks): sprinting in water alone is not swimming.
fn player_is_swimming(mob: &MobCtx<'_>, id: i32) -> bool {
    player_facts(mob, id).is_some_and(|facts| facts.swimming)
}

/// The player facts of `id`.
fn player_facts(mob: &MobCtx<'_>, id: i32) -> Option<crate::world::PlayerFacts> {
    mob.world
        .players()
        .iter()
        .find(|facts| facts.entity_id == id)
        .copied()
}

/// `distanceToSqr(player)`.
fn player_distance_sqr(mob: &MobCtx<'_>, id: i32) -> f64 {
    let Some(facts) = player_facts(mob, id) else {
        return f64::MAX;
    };
    let pos = mob.base().pos;
    let dx = facts.feet.x - pos.x;
    let dy = facts.feet.y - pos.y;
    let dz = facts.feet.z - pos.z;
    dx * dx + dy * dy + dz * dz
}

/// `BlockPos.containing(x, mob.getY(), z).closerToCenterThan(mob.position(), d)`.
fn closer_than_center(treasure: BlockPos, pos: Vec3, distance: f64) -> bool {
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
    let level = BlockPos::new(treasure.x, pos.y.floor() as i32, treasure.z);
    closer_to_center_than(level, pos, distance)
}

/// The treasure goal's step: once close to the last target or done, a swim towards the
/// treasure; `true` when no step is found (the goal is stuck).
fn swim_towards_treasure(cx: &mut AiCx<'_, '_>, treasure: BlockPos) -> bool {
    let here = cx.mob.base().pos;
    let close_to_next = cx
        .nav
        .target_pos()
        .is_some_and(|target| closer_to_center_than(target, here, 12.0));
    if !close_to_next && !cx.nav.is_done() {
        return false;
    }
    let goal = Vec3::new(
        f64::from(treasure.x) + 0.5,
        f64::from(treasure.y) + 0.5,
        f64::from(treasure.z) + 0.5,
    );
    let towards = |cx: &mut AiCx<'_, '_>, h, v, angle: f32| {
        random_pos::default_pos_towards(cx.mob, &*cx.nav, h, v, goal, f64::from(angle))
    };
    let mut next = towards(cx, 16, 1, std::f32::consts::FRAC_PI_8)
        .or_else(|| towards(cx, 8, 4, std::f32::consts::FRAC_PI_2));
    if let Some(found) = next {
        #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
        let block = BlockPos::new(
            found.x.floor() as i32,
            found.y.floor() as i32,
            found.z.floor() as i32,
        );
        let world = cx.mob.world.as_dyn();
        if !water_at(world, block) || !is_pathfindable(world.state(block), PathMode::Water) {
            next = towards(cx, 8, 5, std::f32::consts::FRAC_PI_2);
        }
    }
    let Some(next) = next else {
        return true;
    };
    let yaw = crate::entity::mob::kinds::max_head_yaw(cx.mob.mob());
    cx.look
        .set_look_at(next.x, next.y, next.z, yaw + 20.0, MAX_HEAD_ROT);
    cx.nav.move_to_pos(cx.mob, next.x, next.y, next.z, 1.3);
    // `adjustedTickDelay(80)`: the goal ticks every other tick.
    if cx.mob.l().next_int_bounded(reduced_tick_delay(80)) == 0 {
        cx.mob.entity_event(38);
    }
    false
}

/// `Direction.getNearest`'s horizontal step.
fn nearest_horizontal(motion: Vec3) -> (i32, i32) {
    let (x, z) = (motion.x, motion.z);
    if x.abs() >= z.abs() && x != 0.0 {
        (if x > 0.0 { 1 } else { -1 }, 0)
    } else if z != 0.0 {
        (0, if z > 0.0 { 1 } else { -1 })
    } else {
        (0, 0)
    }
}

/// `BreathAirGoal.findAirPosition`: the first air-giving block of the column from the mob's
/// block y to y+8, else 8 above, then a path to it.
fn find_air_position(cx: &mut AiCx<'_, '_>) {
    let pos = cx.mob.base().block_pos();
    let mut destination = None;
    for y in pos.y..=pos.y + 8 {
        let candidate = BlockPos::new(pos.x, y, pos.z);
        let state = cx.mob.world.state(candidate);
        let fluid_empty = crate::fluids::state::fluid_state(state).is_empty();
        let bubble = crate::blocks::families::state::name(state) == "minecraft:bubble_column";
        let pathfindable = crate::entity::ai::path::types::is_pathfindable(
            state,
            crate::entity::ai::path::types::PathMode::Land,
        );
        if (fluid_empty || bubble) && pathfindable {
            destination = Some(candidate);
            break;
        }
    }
    let destination = destination.unwrap_or_else(|| BlockPos::new(pos.x, pos.y + 8, pos.z));
    cx.nav.move_to_pos(
        cx.mob,
        f64::from(destination.x),
        f64::from(destination.y + 1),
        f64::from(destination.z),
        1.0,
    );
}

/// Whether `pos`' fluid is in `#minecraft:dolphin_tries_to_find`.
fn in_dolphin_tries_to_find(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let fluid = crate::fluids::state::fluid_state(world.state(pos)).fluid;
    plank_data::tags::registry_tag("minecraft:fluid", "minecraft:dolphin_tries_to_find")
        .is_some_and(|tag| tag.contains(fluid))
}

/// `TryFindLiquidGoal.start`'s scan: the first position within (2, 2, 2) of the mob (down to
/// its block y) holding a fluid of the tag.
fn find_liquid(world: &dyn BlockWorld, pos: BlockPos) -> Option<BlockPos> {
    for x in pos.x - 2..=pos.x + 2 {
        for y in pos.y - 2..=pos.y {
            for z in pos.z - 2..=pos.z + 2 {
                let candidate = BlockPos::new(x, y, z);
                if in_dolphin_tries_to_find(world, candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// `DolphinJumpGoal.canUse` after the roll: the water and surface are clear along the
/// motion direction at the checked steps.
fn jump_path_is_clear(cx: &mut AiCx<'_, '_>) -> bool {
    const STEPS: [i32; 6] = [0, 1, 4, 5, 6, 7];
    let motion = cx.mob.base().motion;
    let (step_x, step_z) = nearest_horizontal(motion);
    let pos = cx.mob.base().block_pos();
    for step in STEPS {
        let next = BlockPos::new(pos.x + step_x * step, pos.y, pos.z + step_z * step);
        let state = cx.mob.world.state(next);
        let water = crate::fluids::state::fluid_state(state).is_water()
            && !crate::blocks::families::state::in_static_tag(
                state,
                "minecraft:blocks_dolphin_jump",
            );
        let above = cx
            .mob
            .world
            .state(BlockPos::new(next.x, next.y + 1, next.z));
        let two = cx
            .mob
            .world
            .state(BlockPos::new(next.x, next.y + 2, next.z));
        if !water || !plank_data::blocks::is_air(above) || !plank_data::blocks::is_air(two) {
            return false;
        }
    }
    true
}

#[cfg(test)]
#[path = "dolphin/tests.rs"]
mod tests;
