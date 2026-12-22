//! `minecraft:happy_ghast` (M11d HG): the species data, its codec and synched flags, the
//! harness and the riders, the flying movement, the still timeout and the baby brain.
//!
//! **Record** ([`HappyGhastData`]): `still_timeout` (saved), the leash holder time, the move
//! control's float duration and the last rider input (runtime only). The happy ghast is an
//! `Animal`: `Age`, `ForcedAge`, `AgeLocked` and `InLove` live in the shared ageable state.
//!
//! **Synched values** ([`sync_data`]): `IS_LEASH_HOLDER` and `STAYS_STILL`, both unset while
//! false.
//!
//! **Harness** ([`interact`]): a body-slot equippable allowed by the harness tag is worn by an
//! adult with an empty body slot; a harnessed happy ghast takes up to four riders
//! ([`MAX_PASSENGERS`]) and a right-click with no item mounts the player.
//!
//! **Riding** ([`ridden_input`], [`tick_ridden`], [`travel`]): the controlling player looks to
//! steer, jump goes up and sneak goes down; the look pitch feeds the input, the yaw turns at
//! an eighth of the difference and the pitch is halved.
//!
//! **Still timeout** ([`post_tick`]): while players stand on the ghast it stays still, the
//! timeout counts down after the first 60 ticks and a rided ghast is dismounted when it is
//! on timeout.
//!
//! **Growth**: the dried ghast block hatches a baby (`growth/eggs.rs`), the brain runs as a
//! baby (`ai`), and the age boundary swaps the baby's flying move control for the adult's
//! ghast move control.

use plank_items::ItemId;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::EntityKind;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl, MoveOperation};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::riding::RideInput;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

#[path = "happy_ghast/ai.rs"]
mod ai;
pub mod goals;
#[cfg(test)]
#[path = "happy_ghast/tests.rs"]
mod tests;

/// `HappyGhast.BABY_SCALE`.
pub const BABY_SCALE: f32 = 0.2375;
/// The baby's eye height (`BABY_DIMENSIONS.withEyeHeight(0.46875)`).
pub const BABY_EYE_HEIGHT: f32 = 0.46875;
/// `HappyGhast.MAX_PASSANGERS`.
pub const MAX_PASSENGERS: usize = 4;
/// `HappyGhast.MAX_STILL_TIMEOUT`.
pub const MAX_STILL_TIMEOUT: i32 = 10;
/// `HappyGhast.STILL_TIMEOUT_ON_LOAD_GRACE_PERIOD`.
pub const STILL_TIMEOUT_ON_LOAD_GRACE_PERIOD: i32 = 60;
/// `HappyGhast.FAST_HEALING_TICKS`.
pub const FAST_HEALING_TICKS: i32 = 20;
/// `HappyGhast.SLOW_HEALING_TICKS`.
pub const SLOW_HEALING_TICKS: i32 = 600;
/// `HappyGhast.WANDER_GROUND_DISTANCE`.
pub const WANDER_GROUND_DISTANCE: i32 = 16;
/// `HappyGhast.SMALL_RESTRICTION_RADIUS`.
pub const SMALL_RESTRICTION_RADIUS: i32 = 32;
/// `HappyGhast.LARGE_RESTRICTION_RADIUS`.
pub const LARGE_RESTRICTION_RADIUS: i32 = 64;
/// `HappyGhast.RESTRICTION_RADIUS_BUFFER`.
pub const RESTRICTION_RADIUS_BUFFER: i32 = 16;
/// The speed multiplier of the ridden movement (`3.9 * flying_speed` on the input, then the
/// travel's own `flying_speed * 5 / 3`).
const RIDDEN_INPUT_SCALE: f32 = 3.9;
/// `HappyGhast`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HappyGhastData {
    /// `serverStillTimeout` (`still_timeout`): the ticks the ghast stays still.
    pub still_timeout: i32,
    /// `leashHolderTime`: ticks the ghast stays a leash holder after a notification.
    pub leash_holder_time: i32,
    /// `GhastMoveControl.floatDuration` (not saved).
    pub float_duration: i32,
    /// The rider input of this tick (the travel reads it, not saved).
    pub ridden_input: Option<Vec3>,
    /// The rider's pitch in degrees (the look input of the next tick, not saved).
    pub rider_pitch: f32,
    /// The baby state the last tick saw (the age boundary detection, not saved).
    pub was_baby: Option<bool>,
    /// The passenger count the last tick saw (the add/remove passenger rules, not saved).
    pub passengers_seen: Option<usize>,
}

impl HappyGhastData {
    /// `readAdditionalSaveData`'s species part: the still timeout.
    pub fn load(&mut self, nbt: &Compound) {
        self.still_timeout = nbt.int("still_timeout").unwrap_or(0);
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        out.insert("still_timeout", self.still_timeout);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["still_timeout"];

/// The happy ghast fields of a mob.
pub fn data(mob: &Mob) -> Option<&HappyGhastData> {
    match &mob.species {
        Species::HappyGhast(data) => Some(data),
        _ => None,
    }
}

/// The happy ghast fields of a mob, mutable.
pub fn data_mut(mob: &mut Mob) -> Option<&mut HappyGhastData> {
    match &mut mob.species {
        Species::HappyGhast(data) => Some(data),
        _ => None,
    }
}

/// Whether the species is the happy ghast.
pub fn is_happy_ghast(species: &Species) -> bool {
    matches!(species, Species::HappyGhast(_))
}

/// Runs `f` on the happy ghast fields of the mob in `cx`.
fn with_data(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut HappyGhastData)) {
    if let Species::HappyGhast(data) = &mut cx.mob_mut().species {
        f(data);
    }
}

/// The still timeout of the mob in `cx`.
fn still_timeout(cx: &MobCtx<'_>) -> i32 {
    data(cx.mob()).map_or(0, |data| data.still_timeout)
}

/// `isOnStillTimeout`: the synched flag or a positive timeout.
pub fn is_on_still_timeout(mob: &Mob) -> bool {
    data(mob).is_some_and(|data| data.still_timeout > 0)
}

/// `staysStill()`: the synched flag, which mirrors a positive timeout.
pub fn stays_still(mob: &Mob) -> bool {
    is_on_still_timeout(mob)
}

/// Writes a boolean synched value of the mob `id`: true sets it, false resets it to the
/// definition's default.
fn sync_bool(world: &mut dyn BlockWorld, id: i32, name: &str, value: bool) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let Some(slot) = index(entity.base.type_id, name) else {
        return;
    };
    if value {
        entity.base.data.set(slot, DataValue::Boolean(true));
    } else {
        entity.base.data.reset(slot);
    }
}

/// `setServerStillTimeout(value)`: stores it and syncs `STAYS_STILL` (vanilla also sends an
/// entity position sync packet when it becomes positive; the game crate has no packet to
/// send here).
pub fn set_server_still_timeout(cx: &mut MobCtx<'_>, value: i32) {
    with_data(cx, |data| data.still_timeout = value);
    sync_bool(cx.world.as_dyn_mut(), cx.id, "STAYS_STILL", value > 0);
}

/// `notifyLeashHolder`: a leash holder that supports the quad leash keeps the leash-holder
/// flag for five ticks.
pub fn notify_leash_holder(mob: &mut Mob, quad_holder: bool) {
    if quad_holder && let Some(data) = data_mut(mob) {
        data.leash_holder_time = 5;
    }
}

/// `setBaby(true)`: the baby start age (the dimensions follow through the shared age code).
/// A baby happy ghast has no goals (its brain runs instead) and a flying navigation, as
/// `babyGhastSetup` does.
pub fn set_baby(entity: &mut crate::entity::Entity) {
    crate::entity::mob::breeding::set_age_of(entity, crate::entity::mob::breeding::BABY_START_AGE);
    let type_id = entity.base.type_id;
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Some(ai) = mob.ai.as_deref_mut() else {
        return;
    };
    ai.goals.goals.clear();
    ai.goals.locks = [None; 4];
    ai.navigation.set_flying_baby(type_id);
}

/// The synched values the record decides.
pub fn sync_data(type_id: i32, ghast: &HappyGhastData, synched: &mut SynchedData) {
    for (name, value) in [
        ("IS_LEASH_HOLDER", ghast.leash_holder_time > 0),
        ("STAYS_STILL", ghast.still_timeout > 0),
    ] {
        if let Some(slot) = index(type_id, name) {
            if value {
                synched.set(slot, DataValue::Boolean(true));
            } else {
                synched.reset(slot);
            }
        }
    }
}

/// The happy ghast's hooks: HG overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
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
        // `HappyGhast.finalizeSpawn` has no own part: `AgeableMob`'s, then `Mob`'s.
        fin.generic(group);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, reason, pos)
    }

    fn custom_server_ai_step(&self, cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
        custom_server_ai_step(cx, brain);
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        ai_step(cx);
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        post_tick(cx);
    }

    fn move_control_tick(
        &self,
        cx: &mut MobCtx<'_>,
        moves: &mut MoveControl,
        jump: &mut JumpControl,
        nav_done: bool,
    ) -> bool {
        move_control_tick(cx, moves, jump, nav_done)
    }

    fn overrides_travel(&self, mob: &Mob) -> bool {
        is_happy_ghast(&mob.species)
    }

    fn travel(
        &self,
        world: &mut dyn BlockWorld,
        id: i32,
    ) -> Option<crate::entity::physics::movement::Landing> {
        travel(world, id)
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn max_head_yaw(&self, _mob: &Mob) -> f32 {
        super::DEFAULT_MAX_HEAD_YAW
    }

    fn ridden_input(&self, mob: &Mob, input: RideInput, _game_time: i64) -> Vec3 {
        ridden_input(mob, input)
    }

    fn ridden_speed(&self, mob: &Mob, _rider_sprinting: bool) -> f32 {
        mob.mob.body.speed
    }

    fn tick_ridden(&self, cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
        tick_ridden(cx, rider, input);
    }

    fn player_controls(&self, mob: &Mob, _hands: &[ItemId]) -> bool {
        player_controls(mob)
    }
}

/// `HappyGhast.registerGoals` in insertion order: the float goal 3, the temptation goal 4
/// (non-pathfinders, 7 blocks) and the random float around 5 over 16 blocks.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    add_adult_goals(ai);
    // The baby's brain (ticked only while a baby, see `custom_server_ai_step`).
    ai.brain = Some(Box::new(Brain::new(
        &ai::brain_spec(type_id),
        &mut JavaRandom::new(0),
    )));
}

/// The adult goal set (also re-added when a baby grows up).
fn add_adult_goals(ai: &mut MobAi) {
    use crate::entity::ai::goal::animal::TemptGoal;
    use crate::entity::ai::goal::movement::FloatGoal;

    let float = FloatGoal::new(&mut ai.navigation);
    ai.goals
        .add(3, GoalKind::HappyGhast(goals::HappyGhastGoal::Float(float)));
    ai.goals.add(
        4,
        GoalKind::HappyGhast(goals::HappyGhastGoal::Tempt(TemptGoal::for_tag(
            1.0,
            "minecraft:happy_ghast_tempt_items",
            false,
        ))),
    );
    ai.goals.add(
        5,
        GoalKind::HappyGhast(goals::HappyGhastGoal::FloatAround(goals::RandomFloatAround)),
    );
}

/// `HappyGhast.customServerAiStep`: a baby ticks its brain and updates the activity; then the
/// home restriction runs.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    if !is_happy_ghast(&cx.mob.mob().species) {
        return;
    }
    if cx.mob.mob().is_baby()
        && let Some(brain) = brain
    {
        brain.tick(cx);
        ai::update_activity(brain);
    }
    check_restriction(cx.mob);
}

/// `checkRestriction`: when not leashed and not a vehicle, keep the home at the block position
/// with radius 64 (adult wearing nothing in the body slot) or 32, refreshed when it is absent,
/// farther than radius + 16 or of another radius.
fn check_restriction(cx: &mut MobCtx<'_>) {
    let leashed = cx
        .mob()
        .mob
        .leash
        .as_ref()
        .and_then(crate::entity::leash::LeashData::holder)
        .is_some();
    if leashed || !cx.base().passenger_ids.is_empty() {
        return;
    }
    let empty_body = cx.mob().mob.equipment.get(EquipmentSlot::Body).is_empty();
    let radius = if !cx.mob().is_baby() && empty_body {
        LARGE_RESTRICTION_RADIUS
    } else {
        SMALL_RESTRICTION_RADIUS
    };
    let pos = cx.base().block_pos();
    let home = cx.mob().mob.home;
    let refresh = match home {
        None => true,
        Some((home, home_radius)) => {
            home_radius != radius || !closer_than(home, pos, radius + RESTRICTION_RADIUS_BUFFER)
        }
    };
    if refresh {
        cx.mob_mut().mob.home = Some((pos, radius));
    }
}

/// `Vec3i.closerThan(other, distance)`: the squared distance is below the square.
fn closer_than(a: plank_types::BlockPos, b: plank_types::BlockPos, distance: i32) -> bool {
    let (dx, dy, dz) = (
        i64::from(a.x) - i64::from(b.x),
        i64::from(a.y) - i64::from(b.y),
        i64::from(a.z) - i64::from(b.z),
    );
    dx * dx + dy * dy + dz * dz < i64::from(distance) * i64::from(distance)
}

/// `HappyGhast.tick`'s server tail: the leash holder flag, the still timeout countdown and
/// the player-above refresh; then the passenger add/remove rules of this tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    if !is_happy_ghast(&cx.mob().species) {
        return;
    }
    let (leash_holder_time, still) =
        data(cx.mob()).map_or_default(|data| (data.leash_holder_time, data.still_timeout));
    let leash_holder_time = (leash_holder_time - 1).max(0);
    with_data(cx, |data| data.leash_holder_time = leash_holder_time);
    sync_bool(
        cx.world.as_dyn_mut(),
        cx.id,
        "IS_LEASH_HOLDER",
        leash_holder_time > 0,
    );
    if still > 0 {
        let tick_count = cx.base().tick_count;
        let next = if tick_count > STILL_TIMEOUT_ON_LOAD_GRACE_PERIOD {
            still - 1
        } else {
            still
        };
        set_server_still_timeout(cx, next);
    }
    if scan_player_above(cx) {
        set_server_still_timeout(cx, MAX_STILL_TIMEOUT);
    }
    passenger_changes(cx);
    age_boundary(cx);
}

/// The add/remove passenger rules: a boarding rider clears the still timeout unless a player
/// stands above, a leaving one restores it, the first rider plays the goggles-down sound and
/// the last the goggles-up one (with the home cleared).
fn passenger_changes(cx: &mut MobCtx<'_>) {
    let count = cx.base().passenger_ids.len();
    let seen = data(cx.mob()).and_then(|data| data.passengers_seen);
    with_data(cx, |data| data.passengers_seen = Some(count));
    let Some(seen) = seen else {
        return;
    };
    if count > seen {
        if !scan_player_above(cx) {
            set_server_still_timeout(cx, 0);
        } else if still_timeout(cx) > MAX_STILL_TIMEOUT {
            set_server_still_timeout(cx, MAX_STILL_TIMEOUT);
        }
        if seen == 0
            && let Some(sound) =
                super::super::sounds::sound_id("minecraft:entity.happy_ghast.harness_goggles_down")
        {
            cx.sound(sound, 1.0, 1.0);
        }
    } else if count < seen {
        set_server_still_timeout(cx, MAX_STILL_TIMEOUT);
        if count == 0 {
            cx.mob_mut().mob.home = None;
            if let Some(sound) =
                super::super::sounds::sound_id("minecraft:entity.happy_ghast.harness_goggles_up")
            {
                cx.sound(sound, 1.0, 1.0);
            }
        }
    }
}

/// The age boundary: the first tick that sees a baby or an adult runs its setup (the still
/// timeout 0 on both sides; a baby's goals are dropped, an adult gets them again, as
/// `babyGhastSetup` and `adultGhastSetup` do).
fn age_boundary(cx: &mut MobCtx<'_>) {
    let baby = cx.mob().is_baby();
    let was = data(cx.mob()).and_then(|data| data.was_baby);
    with_data(cx, |data| data.was_baby = Some(baby));
    let transition = was.is_some_and(|previous| previous != baby);
    let first_baby = was.is_none() && baby;
    if !transition && !first_baby {
        return;
    }
    if transition {
        set_server_still_timeout(cx, 0);
    }
    let type_id = cx.type_id();
    if let Some(ai) = cx.mob_mut().ai.as_deref_mut() {
        if baby {
            ai.goals.goals.clear();
            ai.goals.locks = [None; 4];
            ai.navigation.set_flying_baby(type_id);
        } else {
            ai.navigation = crate::entity::ai::navigation::PathNavigation::for_type(
                type_id,
                crate::entity::ai::navigation::base_follow_range(type_id),
            );
            add_adult_goals(ai);
        }
    }
}

/// `HappyGhast.aiStep`'s tail: heal one point every 20 ticks in the dimension's cloud layer or
/// in precipitation, every 600 otherwise, while hurt and alive.
#[allow(
    clippy::float_cmp,
    reason = "vanilla compares the health with the max exactly"
)]
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if !is_happy_ghast(&cx.mob().species) {
        return;
    }
    if cx.entity().is_none_or(|entity| !entity.base.is_alive()) {
        return;
    }
    let (health, max_health) = {
        let living = &cx.mob().living;
        (living.health, living.max_health())
    };
    if max_health == health {
        return;
    }
    let pos = cx.base().block_pos();
    let raining = crate::world::weather::precipitation_at(cx.world.as_dyn(), pos)
        != crate::world::precipitation::Precipitation::None;
    // `isInClouds() || precipitationAt(...) != NONE`.
    let in_clouds =
        crate::environment::attributes::dimension(cx.world.context_ref().environment.dimension)
            .is_some_and(|dimension| dimension.is_in_clouds(cx.base().pos, cx.base().height));
    let period = if in_clouds || raining {
        FAST_HEALING_TICKS
    } else {
        SLOW_HEALING_TICKS
    };
    if cx.base().tick_count % period != 0 {
        return;
    }
    let id = cx.id;
    super::super::living::with_living(&mut *cx.world, id, |state, ctx| {
        crate::living::damage::heal(state, ctx, 1.0);
    });
}

/// `scanPlayerAboveGhast`: a non-spectator player whose root vehicle is not a happy ghast and
/// whose position is in the detection box above the ghast.
fn scan_player_above(cx: &MobCtx<'_>) -> bool {
    let bb = cx.base().bounding_box();
    let height = f64::from(cx.base().height);
    let detection = [
        bb[0] - 1.0,
        bb[4] - 1.0e-5,
        bb[2] - 1.0,
        bb[3] + 1.0,
        bb[4] + height / 2.0,
        bb[5] + 1.0,
    ];
    for player in cx.world.players() {
        if player.spectator {
            continue;
        }
        let root = root_vehicle(cx, player.entity_id);
        let position = match root {
            Some(id) => match cx.world.context_ref().entities.get(id) {
                Some(entity) => {
                    if matches!(&entity.kind, EntityKind::Mob(mob) if is_happy_ghast(&mob.species))
                    {
                        continue;
                    }
                    entity.base.pos
                }
                None => player.feet,
            },
            None => player.feet,
        };
        if contains(&detection, position) {
            return true;
        }
    }
    false
}

/// The root of a player's vehicle chain.
fn root_vehicle(cx: &MobCtx<'_>, player: i32) -> Option<i32> {
    let mut current = cx.players.vehicle(player)?;
    loop {
        match cx
            .world
            .context_ref()
            .entities
            .get(current)
            .and_then(|entity| entity.base.vehicle)
        {
            Some(next) => current = next,
            None => return Some(current),
        }
    }
}

/// `AABB.contains(Vec3)`.
fn contains(box_: &[f64; 6], point: Vec3) -> bool {
    point.x >= box_[0]
        && point.x < box_[3]
        && point.y >= box_[1]
        && point.y < box_[4]
        && point.z >= box_[2]
        && point.z < box_[5]
}

/// `HappyGhast.mobInteract`: a baby's food, the harness body equip, then the ride.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    if cx.mob().is_baby() {
        return baby_interact(cx, player, hand);
    }
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    let wearing_harness = !cx.mob().mob.equipment.get(EquipmentSlot::Body).is_empty();
    if item != ItemId::AIR
        && !wearing_harness
        && can_equip_harness(item)
        && cx.entity().is_some_and(|entity| entity.base.is_alive())
    {
        equip_harness(cx, item);
        return InteractionResult::Success(SwingSource::Client);
    }
    let sneaking = crate::entity::mob::steer::player_facts(cx.world.as_dyn(), player)
        .is_some_and(|facts| facts.sneaking);
    if wearing_harness && !sneaking {
        // The mount is the action, returned without the `Animal` super; the hand
        // keeps its item (vanilla swings the arm, which the app would need a
        // result for: a consuming result would run the food branch). The
        // dispatcher turns the no-super pass into a plain `Pass` for the caller.
        // Shears never reach this branch: the harness already came off in the
        // generic equipment path, ahead of this interaction.
        let _ = crate::entity::mount::mount_player(cx.world, cx.players, player, cx.id);
        return InteractionResult::PassNoSuper;
    }
    InteractionResult::Pass
}

/// A baby's interaction: the food ages it up a tenth of its remaining time (the age lock is
/// not handled here).
fn baby_interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if is_food(item) && crate::entity::mob::breeding::can_age_up(cx.mob()) {
        let age = crate::entity::mob::breeding::age(cx.mob());
        crate::entity::mob::breeding::age_up(
            cx,
            crate::entity::mob::breeding::speed_up_seconds_when_feeding(-age),
            true,
        );
        return InteractionResult::Success(SwingSource::Client);
    }
    InteractionResult::Pass
}

/// Whether the item is a harness that may equip on the happy ghast: a body-slot equippable,
/// usable on interact, whose allowed entities include the happy ghast.
pub fn can_equip_harness(item: ItemId) -> bool {
    let stack = plank_items::ItemStack::of(item, 1);
    let Some(equippable) = crate::menu::slot::equippable(&stack) else {
        return false;
    };
    if equippable.slot != EquipmentSlot::Body || !equippable.equip_on_interact {
        return false;
    }
    allowed_entity(equippable.allowed_entities.as_ref())
}

/// Whether the allowed-entities set lets a happy ghast wear the item (all when absent).
fn allowed_entity(
    set: Option<&plank_items::registry::HolderSet<plank_items::registry::EntityTypes>>,
) -> bool {
    use plank_items::registry::{EntityTypes, HolderSet, Ref};
    let Some(set) = set else {
        return true;
    };
    let Some(id) = Ref::<EntityTypes>::from_name("minecraft:happy_ghast").map(Ref::id) else {
        return false;
    };
    match set {
        HolderSet::Direct(_) => set.contains_direct(id),
        HolderSet::Tag(tag) => {
            plank_data::tags::registry_tag("minecraft:entity_type", tag.as_str())
                .is_some_and(|tag| tag.contains(id))
        }
    }
}

/// `Equippable.equipOnTarget` for the harness: the body slot, the guaranteed drop, and the
/// equippable's sound (one `E.nextLong` seeds it when the ghast is not silent).
fn equip_harness(cx: &mut MobCtx<'_>, item: ItemId) {
    let stack = plank_items::ItemStack::of(item, 1);
    cx.mob_mut()
        .mob
        .equipment
        .set(EquipmentSlot::Body, stack.clone());
    cx.mob_mut().mob.drop_chances.set(EquipmentSlot::Body, 2.0);
    if cx.base().silent {
        return;
    }
    if let Some(equippable) = crate::menu::slot::equippable(&stack)
        && let Some(holder) = equippable.equip_sound.as_ref()
    {
        let _seed = cx.e().next_long();
        let sound = match holder {
            plank_items::registry::Holder::Reference(sound) => Some(sound.id()),
            plank_items::registry::Holder::Direct(direct) => {
                crate::interaction::consume::named_sound(&direct.sound_id.to_string())
            }
        };
        if let Some(sound) = sound {
            cx.sound(sound, 1.0, 1.0);
        }
    }
}

/// `isFood`: `#minecraft:happy_ghast_food`.
pub fn is_food(item: ItemId) -> bool {
    plank_data::tags::static_tag("minecraft:item", "minecraft:happy_ghast_food")
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// The mob's sound events: the ghastling's by a baby, the happy ghast's otherwise.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let baby = mob.is_baby();
    let sound = super::super::sounds::sound_id;
    MobSoundSet {
        ambient: sound(if baby {
            "minecraft:entity.ghastling.ambient"
        } else {
            "minecraft:entity.happy_ghast.ambient"
        }),
        hurt: sound(if baby {
            "minecraft:entity.ghastling.hurt"
        } else {
            "minecraft:entity.happy_ghast.hurt"
        }),
        death: sound(if baby {
            "minecraft:entity.ghastling.death"
        } else {
            "minecraft:entity.happy_ghast.death"
        }),
        step: None,
    }
}

/// `HappyGhast.checkSpawnRules`: `Animal.checkAnimalSpawnRules` (the ground is
/// `#animals_spawnable_on` and the light is bright enough, a trial spawner ignoring it).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    let bright = matches!(reason, crate::hooks::SpawnReason::TrialSpawner)
        || crate::world::light::raw_brightness(world, pos, 0) > 8;
    crate::blocks::families::state::in_tag(world.state(below), "minecraft:animals_spawnable_on")
        && bright
}

// =============================================================================================
// The move control
// =============================================================================================

/// The move control of a happy ghast: the adult's `GhastMoveControl` (`careful = true`, gated
/// by `isOnStillTimeout`: waiting and stopping in place while still) or the baby's
/// `FlyingMoveControl(180, true)`. Replaces the default control.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (jump, nav_done);
    if !is_happy_ghast(&cx.mob().species) {
        return false;
    }
    if cx.mob().is_baby() {
        return baby_move_control(cx, moves);
    }
    if is_on_still_timeout(cx.mob()) {
        moves.set_wait();
        stop_in_place(cx);
    }
    if moves.operation != MoveOperation::MoveTo {
        return true;
    }
    let float_duration = data(cx.mob()).map_or(0, |data| data.float_duration);
    with_data(cx, |data| data.float_duration = float_duration - 1);
    if float_duration > 0 {
        return true;
    }
    let refill = float_duration - 1 + cx.e().next_int(5) + 2;
    with_data(cx, |data| data.float_duration = refill);
    let pos = cx.base().pos;
    let travel = Vec3::new(
        moves.wanted.x - pos.x,
        moves.wanted.y - pos.y,
        moves.wanted.z - pos.z,
    );
    if can_reach(cx.world.as_dyn(), cx.id, pos, travel) {
        let speed = cx.attribute("minecraft:flying_speed") * 5.0 / 3.0;
        let push = scale(normalize(travel), speed);
        let base = cx.base_mut();
        base.motion = Vec3::new(
            base.motion.x + push.x,
            base.motion.y + push.y,
            base.motion.z + push.z,
        );
    } else {
        moves.set_wait();
    }
    true
}

/// `Mob.stopInPlace`: no inputs, no speed, no motion.
fn stop_in_place(cx: &mut MobCtx<'_>) {
    {
        let body = &mut cx.mob_mut().mob.body;
        body.xxa = 0.0;
        body.yya = 0.0;
        body.zza = 0.0;
        body.speed = 0.0;
    }
    cx.base_mut().motion = Vec3::ZERO;
}

/// `FlyingMoveControl(180, true)`: turn toward the wanted position (up to 180 degrees), set
/// the speed from the flying (or ground) attribute and the vertical input from the wanted
/// height; no gravity while moving.
fn baby_move_control(cx: &mut MobCtx<'_>, moves: &mut MoveControl) -> bool {
    use crate::entity::ai::control::rotlerp;
    if moves.operation != MoveOperation::MoveTo {
        let body = &mut cx.mob_mut().mob.body;
        body.yya = 0.0;
        body.zza = 0.0;
        return true;
    }
    moves.operation = MoveOperation::Wait;
    cx.base_mut().no_gravity = true;
    let pos = cx.base().pos;
    let (xd, yd, zd) = (
        moves.wanted.x - pos.x,
        moves.wanted.y - pos.y,
        moves.wanted.z - pos.z,
    );
    let dd = xd * xd + yd * yd + zd * zd;
    if dd < f64::from(2.500_000_3e-7_f32) {
        let body = &mut cx.mob_mut().mob.body;
        body.yya = 0.0;
        body.zza = 0.0;
        return true;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
    let yaw_d =
        (crate::util::mth::atan2(zd, xd) * 180.0 / f64::from(std::f32::consts::PI)) as f32 - 90.0;
    let yaw = rotlerp(cx.base().yaw, yaw_d, 180.0);
    cx.base_mut().yaw = yaw;
    let on_ground = cx.base().on_ground;
    let attribute = if on_ground {
        cx.attribute(crate::attribute::definitions::names::MOVEMENT_SPEED)
    } else {
        cx.attribute("minecraft:flying_speed")
    };
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
    let speed = (moves.speed_modifier * attribute) as f32;
    cx.mob_mut().mob.body.speed = speed;
    let sd = (xd * xd + zd * zd).sqrt();
    if yd.abs() > 1.0e-5 || sd.abs() > 1.0e-5 {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
        let pitch_d =
            (-(crate::util::mth::atan2(yd, sd) * 180.0 / f64::from(std::f32::consts::PI))) as f32;
        let pitch = rotlerp(cx.base().pitch, pitch_d, 180.0);
        cx.base_mut().pitch = pitch;
        let yya = if yd > 0.0 { speed } else { -speed };
        cx.mob_mut().mob.body.yya = yya;
    }
    true
}

/// `GhastMoveControl.canReach(travel)` with `careful = true` of the stored ghast `id` at
/// `start`: every block of the destination box inflated by one must be traversable (air, or an
/// empty collision shape with no fluid and not in `#happy_ghast_avoids`), then the swept
/// blocks must not collide with the box moving along it.
#[allow(
    clippy::cast_possible_truncation,
    reason = "block coordinates of the world's range"
)]
fn can_reach(world: &dyn BlockWorld, id: i32, start: Vec3, travel: Vec3) -> bool {
    use crate::entity::physics::inside::{
        ContactBody, collided_with_shape_moving_from, for_each_block_intersected_between,
    };
    use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};

    let Some(body) = ContactBody::of_stored(world, id) else {
        return false;
    };
    let aabb = body.box_at(start);
    let destination = [
        aabb[0] + travel.x,
        aabb[1] + travel.y,
        aabb[2] + travel.z,
        aabb[3] + travel.x,
        aabb[4] + travel.y,
        aabb[5] + travel.z,
    ];
    // The careful pass: every block of the inflated destination box.
    let from = [
        destination[0].floor() as i32 - 1,
        destination[1].floor() as i32 - 1,
        destination[2].floor() as i32 - 1,
    ];
    let to = [
        destination[3].ceil() as i32 + 1,
        destination[4].ceil() as i32 + 1,
        destination[5].ceil() as i32 + 1,
    ];
    for x in from[0]..to[0] {
        for y in from[1]..to[1] {
            for z in from[2]..to[2] {
                let block = plank_types::BlockPos::new(x, y, z);
                if !traversal_possible(world, block) {
                    return false;
                }
            }
        }
    }
    let end = Vec3::new(start.x + travel.x, start.y + travel.y, start.z + travel.z);
    for_each_block_intersected_between(start, end, &destination, &mut |block, _| {
        if intersects_block(&aabb, block) {
            return true;
        }
        let state = world.state(block);
        if plank_data::blocks::is_air(state) {
            return true;
        }
        if crate::blocks::families::state::in_tag(state, "minecraft:happy_ghast_avoids") {
            return false;
        }
        let boxes: Vec<_> = collision_shape_for(world, state, block, &CollisionContext::empty())
            .iter()
            .map(|shape| {
                let (x, y, z) = (f64::from(block.x), f64::from(block.y), f64::from(block.z));
                [
                    shape[0] + x,
                    shape[1] + y,
                    shape[2] + z,
                    shape[3] + x,
                    shape[4] + y,
                    shape[5] + z,
                ]
            })
            .collect();
        !collided_with_shape_moving_from(&body, start, end, &boxes)
    })
}

/// `blockTraversalPossible(level, null, null, pos, false, false)`: air, or an empty collision
/// shape with no fluid and not in `#happy_ghast_avoids`.
fn traversal_possible(world: &dyn BlockWorld, block: plank_types::BlockPos) -> bool {
    use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};

    let state = world.state(block);
    if plank_data::blocks::is_air(state) {
        return true;
    }
    if crate::blocks::families::state::in_tag(state, "minecraft:happy_ghast_avoids") {
        return false;
    }
    if !crate::fluids::state::fluid_state(state).is_empty() {
        return false;
    }
    collision_shape_for(world, state, block, &CollisionContext::empty()).is_empty()
}

/// `AABB.intersects(BlockPos)`: the box overlaps the block's cell (strictly).
fn intersects_block(aabb: &[f64; 6], block: plank_types::BlockPos) -> bool {
    let (x, y, z) = (f64::from(block.x), f64::from(block.y), f64::from(block.z));
    aabb[0] < x + 1.0
        && aabb[3] > x
        && aabb[1] < y + 1.0
        && aabb[4] > y
        && aabb[2] < z + 1.0
        && aabb[5] > z
}

/// `Vec3.normalize` of the repo's projectile helper.
fn normalize(v: Vec3) -> Vec3 {
    crate::entity::projectile::motion::normalize(v)
}

/// `Vec3.scale`.
fn scale(v: Vec3, factor: f64) -> Vec3 {
    crate::entity::projectile::motion::scale(v, factor)
}

// =============================================================================================
// Riding
// =============================================================================================

/// `getControllingPassenger() instanceof Player`: wearing a harness and not on the still
/// timeout (the shared rule takes the first passenger when it is a player).
pub fn player_controls(mob: &Mob) -> bool {
    can_equip_harness(mob.mob.equipment.get(EquipmentSlot::Body).item())
        && !is_on_still_timeout(mob)
}

/// `getRiddenInput(controller, selfInput)`: the strafe, the pitch-look forward and up, the
/// jump up and the sneak down, scaled by `3.9 * flying_speed`.
pub fn ridden_input(mob: &Mob, input: RideInput) -> Vec3 {
    let rider_pitch = data(mob).map_or(0.0, |data| data.rider_pitch);
    // The look only counts while the rider pushes forward or back; a backward push
    // meets the look halfway, in both components.
    let push = input.zza();
    let (forward, mut up) = if push == 0.0 {
        (0.0_f32, 0.0_f32)
    } else {
        pitch_look_components(rider_pitch, push < 0.0)
    };
    if input.jump {
        up += 0.5;
    }
    if input.sneak {
        up -= 0.5;
    }
    let flying_speed = mob.living.attributes.value("minecraft:flying_speed");
    let factor = f64::from(RIDDEN_INPUT_SCALE) * flying_speed;
    scale(
        Vec3::new(f64::from(input.xxa()), f64::from(up), f64::from(forward)),
        factor,
    )
}

/// The forward and up components of the rider's pitch look: the pitch converted to
/// radians once, then its cosine forward and negated sine up, both halved against a
/// backward push.
fn pitch_look_components(rider_pitch: f32, backward: bool) -> (f32, f32) {
    let pitch = rider_pitch * (std::f32::consts::PI / 180.0);
    let mut forward_look = crate::util::mth::cos(pitch);
    let mut up_look = -crate::util::mth::sin(pitch);
    if backward {
        forward_look *= -0.5;
        up_look *= -0.5;
    }
    (forward_look, up_look)
}

/// `tickRidden(controller, riddenInput)`: the yaw turns an eighth of the way to the rider's,
/// the pitch takes half of it, the body and head follow; the input is kept for the travel.
pub fn tick_ridden(cx: &mut MobCtx<'_>, rider: i32, input: Vec3) {
    let Some(living) = cx.players.living(rider) else {
        return;
    };
    let yaw = {
        let current = cx.base().yaw;
        let difference = crate::entity::ai::control::wrap_degrees(living.yaw - current);
        current + difference * 0.08
    };
    let pitch = living.pitch * 0.5;
    {
        let base = cx.base_mut();
        base.yaw = yaw;
        base.pitch = pitch;
        base.old_yaw = yaw;
    }
    {
        let body = &mut cx.mob_mut().mob.body;
        body.head_yaw = yaw;
        body.old_head_yaw = yaw;
        body.body_yaw = yaw;
        body.old_body_yaw = yaw;
    }
    with_data(cx, |data| {
        data.ridden_input = Some(input);
        data.rider_pitch = living.pitch;
    });
}

/// The player directly controlling the stored mob `id`, if any (the first passenger is a
/// player of the level).
fn player_controller(world: &dyn BlockWorld, id: i32) -> Option<i32> {
    let first = *world
        .context_ref()
        .entities
        .get(id)?
        .base
        .passenger_ids
        .first()?;
    world
        .players()
        .iter()
        .any(|player| player.entity_id == first)
        .then_some(first)
}

/// `HappyGhast.travel`: `travelFlying(input, speed, speed, speed)` with
/// `speed = flying_speed * 5 / 3`; the input is the ridden one when a player controls it,
/// zero otherwise (the AI's motion comes from the move control). No landing is reported:
/// `checkFallDamage` does nothing.
pub fn travel(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<crate::entity::physics::movement::Landing> {
    use crate::entity::physics::movement::{self, MoveFacts, MoverType};

    let (in_water, in_lava, motion, yaw, input, speed) = {
        let entity = world.context_ref().entities.get(id)?;
        let first_tick = entity.base.tick_count <= 1;
        let lava = !first_tick
            && crate::entity::physics::fluid::lava_height(world.as_dyn(), id)
                .is_some_and(|height| height > 0.0);
        let ridden = player_controller(world.as_dyn(), id).is_some();
        let (input, flying_speed) = match &entity.kind {
            EntityKind::Mob(mob) => {
                let flying_speed = mob.living.attributes.value("minecraft:flying_speed");
                let input = if ridden {
                    match &mob.species {
                        Species::HappyGhast(data) => data.ridden_input.unwrap_or(Vec3::ZERO),
                        _ => Vec3::ZERO,
                    }
                } else {
                    Vec3::ZERO
                };
                (input, flying_speed)
            }
            _ => (Vec3::ZERO, 0.0),
        };
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
        let speed = (flying_speed as f32) * 5.0 / 3.0;
        (
            entity.base.physics.in_water,
            lava,
            entity.base.motion,
            entity.base.yaw,
            input,
            speed,
        )
    };
    let moved = crate::living::travel::move_relative(motion, speed, input, yaw);
    let entity = world.context().entities.get_mut(id)?;
    let facts = MoveFacts::of(entity);
    let mut state = std::mem::take(&mut entity.base.physics);
    movement::move_with(world, id, &mut state, &facts, MoverType::SelfMove, moved);
    let entity = world.context().entities.get_mut(id)?;
    entity.base.physics = state;
    let factor = if in_water {
        f64::from(0.8_f32)
    } else if in_lava {
        0.5
    } else {
        f64::from(0.91_f32)
    };
    entity.base.motion = scale(entity.base.motion, factor);
    None
}

// =============================================================================================
// The look control
// =============================================================================================

/// `Mth.wrapDegrees90`: into `[-45, 45)`.
fn wrap_degrees90(angle: f32) -> f32 {
    let mut normalized = angle % 90.0;
    if normalized >= 45.0 {
        normalized -= 90.0;
    }
    if normalized < -45.0 {
        normalized += 90.0;
    }
    normalized
}

/// `HappyGhast.HappyGhastLookControl.tick`: while still, the yaw turns to the nearest multiple
/// of 90 and the head follows it; with no look target, the yaw faces the movement direction.
/// Whether it handled the tick (the shared control runs otherwise, for a look target).
pub fn look_tick(
    cx: &mut MobCtx<'_>,
    look: &mut crate::entity::ai::control::LookControl,
    nav_done: bool,
) -> bool {
    let _ = nav_done;
    if !is_happy_ghast(&cx.mob().species) {
        return false;
    }
    if is_on_still_timeout(cx.mob()) {
        let yaw = cx.base().yaw;
        let close_angle = wrap_degrees90(yaw);
        cx.base_mut().yaw = yaw - close_angle;
        let yaw = cx.base().yaw;
        cx.mob_mut().mob.body.head_yaw = yaw;
        return true;
    }
    if look.look_at_cooldown > 0 {
        return false;
    }
    face_movement_direction(cx);
    true
}

/// `Ghast.faceMovementDirection(ghast)`: the yaw (and the body's) towards the motion without a
/// target, else towards a target within 64 blocks.
fn face_movement_direction(cx: &mut MobCtx<'_>) {
    let to_yaw = |x: f64, z: f64| -> f32 {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let angle = crate::util::mth::atan2(x, z) as f32;
        -angle * (180.0_f32 / std::f32::consts::PI)
    };
    let yaw = match cx.target() {
        None => {
            let motion = cx.base().motion;
            Some(to_yaw(motion.x, motion.z))
        }
        Some(target) => cx.living(target).and_then(|facts| {
            let pos = cx.base().pos;
            (crate::entity::ai::goal::target::dist_sqr(facts.pos, pos) < 4096.0)
                .then(|| to_yaw(facts.pos.x - pos.x, facts.pos.z - pos.z))
        }),
    };
    if let Some(yaw) = yaw {
        cx.base_mut().yaw = yaw;
        cx.mob_mut().mob.body.body_yaw = yaw;
    }
}

// =============================================================================================
// Mount attachments and dismounting
// =============================================================================================

/// `getPassengerAttachmentPoint` of a happy ghast: the four seats on its back (before the yaw
/// rotation), by passenger index; `None` for another vehicle.
pub fn passenger_attachment(vehicle: &crate::entity::Entity, index: usize) -> Option<Vec3> {
    const SEATS: [Vec3; MAX_PASSENGERS] = [
        Vec3::new(0.0, 4.0, 1.7),
        Vec3::new(-1.7, 4.0, 0.0),
        Vec3::new(0.0, 4.0, -1.7),
        Vec3::new(1.7, 4.0, 0.0),
    ];
    let crate::entity::EntityKind::Mob(mob) = &vehicle.kind else {
        return None;
    };
    if !is_happy_ghast(&mob.species) {
        return None;
    }
    // A baby ghast's seats are its baby dimensions' scaled points (the type's box
    // scaled `BABY_SCALE`), then scaled by `getScale` like every attachment.
    let baby_factor = if mob.is_baby() { BABY_SCALE } else { 1.0 };
    let scale = f64::from(super::super::scale_of(mob) * baby_factor);
    let seat = SEATS[index.min(MAX_PASSENGERS - 1)];
    Some(Vec3::new(seat.x * scale, seat.y * scale, seat.z * scale))
}

/// `getDismountLocationForPassenger`: on top of the ghast.
pub fn dismount_location(pos: Vec3, top: f64) -> Vec3 {
    Vec3::new(pos.x, top, pos.z)
}

/// `canAddPassenger`: fewer than four riders.
pub fn can_add_passenger(passengers: usize) -> bool {
    passengers < MAX_PASSENGERS
}

/// The body slot of the harness is only usable by a living adult (`canUseSlot`).
pub fn can_use_body_slot(mob: &Mob) -> bool {
    !mob.is_baby() && mob.living.health > 0.0
}
