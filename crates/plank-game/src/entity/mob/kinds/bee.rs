//! `minecraft:bee` (M11d BE): the species data, its codec and synched flags, the goal set
//! (with [`goals`]), the sting and the hive interplay.
//!
//! **Saved keys** ([`BeeData`], [`KEYS`]): `hive_pos` and `flower_pos` (int arrays, only when
//! set), `HasNectar`, `HasStung`, `TicksSincePollination`, `CannotEnterHiveTicks`,
//! `CropsGrownSincePollination`, then the neutral mob's persistent anger (`anger.rs`).
//!
//! **Synched values** ([`sync_data`]): `DATA_FLAGS_ID` (a byte: rolling 2, stung 4, nectar 8;
//! 0 stays unset) and `DATA_ANGER_END_TIME` (a long, unset while not positive).
//!
//! **Behaviour** (`Hooks::custom_server_ai_step`, `Hooks::ai_step`): the underwater ticks and
//! drowning, the sting's death countdown, the no-nectar counter, the anger update; then the
//! stay-out and locate cooldowns and the rolling flag.

use plank_items::ItemId;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::super::anger::{self, NeutralAnger};
use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::attribute::definitions::names;
use crate::entity::ai::Navigator as _;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::loot::random::RandomSource as _;

pub mod goals;

pub use goals::BeeGoal;

/// `Bee.STING_DEATH_COUNTDOWN`.
pub const STING_DEATH_COUNTDOWN: i32 = 1200;
/// `Bee.TICKS_BEFORE_GOING_TO_KNOWN_FLOWER`.
pub const TICKS_BEFORE_GOING_TO_KNOWN_FLOWER: i32 = 600;
/// `Bee.TICKS_WITHOUT_NECTAR_BEFORE_GOING_HOME`.
pub const TICKS_WITHOUT_NECTAR_BEFORE_GOING_HOME: i32 = 3600;
/// `Bee.MIN_ATTACK_DIST`.
pub const MIN_ATTACK_DIST: i32 = 4;
/// `Bee.MAX_CROPS_GROWABLE`.
pub const MAX_CROPS_GROWABLE: i32 = 10;
/// `Bee.POISON_SECONDS_NORMAL`.
pub const POISON_SECONDS_NORMAL: i32 = 10;
/// `Bee.POISON_SECONDS_HARD`.
pub const POISON_SECONDS_HARD: i32 = 18;
/// `Bee.TOO_FAR_DISTANCE`.
pub const TOO_FAR_DISTANCE: i32 = 48;
/// `Bee.HIVE_CLOSE_ENOUGH_DISTANCE`.
pub const HIVE_CLOSE_ENOUGH_DISTANCE: i32 = 2;
/// `Bee.RESTRICTED_WANDER_DISTANCE_REDUCTION`.
pub const RESTRICTED_WANDER_DISTANCE_REDUCTION: i32 = 24;
/// `Bee.DEFAULT_WANDER_DISTANCE_REDUCTION`.
pub const DEFAULT_WANDER_DISTANCE_REDUCTION: i32 = 16;
/// `Bee.PATHFIND_TO_HIVE_WHEN_CLOSER_THAN`.
pub const PATHFIND_TO_HIVE_WHEN_CLOSER_THAN: i32 = 16;
/// `Bee.HIVE_SEARCH_DISTANCE`.
pub const HIVE_SEARCH_DISTANCE: i32 = 20;
/// `Bee.COOLDOWN_BEFORE_LOCATING_NEW_HIVE`.
pub const COOLDOWN_BEFORE_LOCATING_NEW_HIVE: i32 = 200;
/// `Bee.COOLDOWN_BEFORE_LOCATING_NEW_FLOWER`.
pub const COOLDOWN_BEFORE_LOCATING_NEW_FLOWER: i32 = 200;
/// `Bee.MIN_FIND_FLOWER_RETRY_COOLDOWN`.
pub const MIN_FIND_FLOWER_RETRY_COOLDOWN: i32 = 20;
/// `Bee.MAX_FIND_FLOWER_RETRY_COOLDOWN`.
pub const MAX_FIND_FLOWER_RETRY_COOLDOWN: i32 = 60;

/// `Bee.FLAG_ROLL`.
pub const FLAG_ROLL: i8 = 2;
/// `Bee.FLAG_HAS_STUNG`.
pub const FLAG_HAS_STUNG: i8 = 4;
/// `Bee.FLAG_HAS_NECTAR`.
pub const FLAG_HAS_NECTAR: i8 = 8;

/// `Bee`'s fields: the saved state, the neutral anger and the runtime counters.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "independent vanilla flags")]
pub struct BeeData {
    /// `hive_pos` (saved): the hive the bee knows.
    pub hive_pos: Option<BlockPos>,
    /// `flower_pos` (saved): the flower the bee knows.
    pub flower_pos: Option<BlockPos>,
    /// `HasNectar` (synched flag 8).
    pub has_nectar: bool,
    /// `HasStung` (synched flag 4).
    pub has_stung: bool,
    /// `TicksSincePollination` (saved): the no-nectar counter.
    pub ticks_without_nectar_since_exiting_hive: i32,
    /// `CannotEnterHiveTicks` (saved): the stay-out countdown.
    pub stay_out_of_hive_countdown: i32,
    /// `CropsGrownSincePollination` (saved).
    pub crops_grown_since_pollination: i32,
    /// `NeutralMob`'s persistent anger.
    pub anger: NeutralAnger,
    /// `timeSinceSting` (not saved).
    pub time_since_sting: i32,
    /// `underWaterTicks` (not saved).
    pub under_water_ticks: i32,
    /// `remainingCooldownBeforeLocatingNewHive` (not saved).
    pub remaining_cooldown_before_locating_new_hive: i32,
    /// `remainingCooldownBeforeLocatingNewFlower` (not saved).
    pub remaining_cooldown_before_locating_new_flower: i32,
    /// The rolling flag (synched flag 2): `rollAmount`/`rollAmountO` smooth it for clients.
    pub rolling: bool,
    /// `rollAmount`.
    pub roll_amount: f32,
    /// `rollAmountO`.
    pub roll_amount_o: f32,
    /// `BeeGoToHiveGoal`'s travelling ticks.
    pub go_to_hive_travelling_ticks: i32,
    /// `BeeGoToHiveGoal`'s blacklisted hives (at most three, oldest dropped).
    pub blacklisted_hives: Vec<BlockPos>,
    /// `BeeGoToHiveGoal`'s stuck ticks.
    pub go_to_hive_ticks_stuck: i32,
    /// `BeeGoToHiveGoal`'s last path, as its target and done flag (a cheap identity).
    pub go_to_hive_last_path: Option<(BlockPos, bool)>,
    /// `BeeGoToKnownFlowerGoal`'s travelling ticks.
    pub go_to_flower_travelling_ticks: i32,
    /// `BeePollinateGoal`'s `pollinating`.
    pub pollinating: bool,
    /// `BeePollinateGoal`'s `successfulPollinatingTicks`.
    pub successful_pollinating_ticks: i32,
    /// `BeePollinateGoal`'s `pollinatingTicks`.
    pub pollinating_ticks: i32,
    /// `BeePollinateGoal`'s `lastSoundPlayedTick`.
    pub last_sound_played_tick: i32,
    /// `BeePollinateGoal`'s `hoverPos`.
    pub hover_pos: Option<Vec3>,
    /// `BeePollinateGoal`'s `unreachableFlowerCache`: a flower position to the game time
    /// until which its failed path is remembered (600 ticks from the failure).
    pub unreachable_flower_cache: std::collections::HashMap<BlockPos, i64>,
    /// `ValidateHiveGoal`'s `lastValidateTick`.
    pub validate_hive_last_tick: i64,
    /// `ValidateHiveGoal`'s cooldown.
    pub validate_hive_cooldown: i32,
    /// `ValidateFlowerGoal`'s `lastValidateTick`.
    pub validate_flower_last_tick: i64,
    /// `ValidateFlowerGoal`'s cooldown.
    pub validate_flower_cooldown: i32,
}

impl Default for BeeData {
    fn default() -> Self {
        Self {
            hive_pos: None,
            flower_pos: None,
            has_nectar: false,
            has_stung: false,
            ticks_without_nectar_since_exiting_hive: 0,
            stay_out_of_hive_countdown: 0,
            crops_grown_since_pollination: 0,
            // A fresh mob is not angry: the synched anger end time's default is -1.
            anger: NeutralAnger {
                end_time: -1,
                ..NeutralAnger::default()
            },
            time_since_sting: 0,
            under_water_ticks: 0,
            remaining_cooldown_before_locating_new_hive: 0,
            remaining_cooldown_before_locating_new_flower: 0,
            rolling: false,
            roll_amount: 0.0,
            roll_amount_o: 0.0,
            go_to_hive_travelling_ticks: 0,
            blacklisted_hives: Vec::new(),
            go_to_hive_ticks_stuck: 0,
            go_to_hive_last_path: None,
            go_to_flower_travelling_ticks: 0,
            pollinating: false,
            successful_pollinating_ticks: 0,
            pollinating_ticks: 0,
            last_sound_played_tick: 0,
            hover_pos: None,
            unreachable_flower_cache: std::collections::HashMap::new(),
            validate_hive_last_tick: -1,
            validate_hive_cooldown: 0,
            validate_flower_last_tick: -1,
            validate_flower_cooldown: 0,
        }
    }
}

/// A block position stored as an int array of three.
fn save_pos(out: &mut Compound, key: &str, pos: Option<BlockPos>) {
    if let Some(pos) = pos {
        out.insert(key, Tag::IntArray(vec![pos.x, pos.y, pos.z]));
    }
}

/// A block position read from an int array of three.
fn read_pos(nbt: &Compound, key: &str) -> Option<BlockPos> {
    match nbt.int_array(key)? {
        [x, y, z] => Some(BlockPos::new(*x, *y, *z)),
        _ => None,
    }
}

impl BeeData {
    /// `readAdditionalSaveData`'s species part, in source order: the nectar flag (which
    /// resets the no-nectar counter), the stung flag, the counters, the positions, then the
    /// persistent anger.
    pub fn load(&mut self, nbt: &Compound) {
        self.set_has_nectar(nbt.boolean("HasNectar").unwrap_or(false));
        self.has_stung = nbt.boolean("HasStung").unwrap_or(false);
        self.ticks_without_nectar_since_exiting_hive =
            nbt.int("TicksSincePollination").unwrap_or(0);
        self.stay_out_of_hive_countdown = nbt.int("CannotEnterHiveTicks").unwrap_or(0);
        self.crops_grown_since_pollination = nbt.int("CropsGrownSincePollination").unwrap_or(0);
        self.hive_pos = read_pos(nbt, "hive_pos");
        self.flower_pos = read_pos(nbt, "flower_pos");
        self.anger.load(nbt);
    }

    /// `addAdditionalSaveData`'s species part, in source order.
    pub fn save(&self, out: &mut Compound) {
        save_pos(out, "hive_pos", self.hive_pos);
        save_pos(out, "flower_pos", self.flower_pos);
        out.insert("HasNectar", self.has_nectar);
        out.insert("HasStung", self.has_stung);
        out.insert(
            "TicksSincePollination",
            self.ticks_without_nectar_since_exiting_hive,
        );
        out.insert("CannotEnterHiveTicks", self.stay_out_of_hive_countdown);
        out.insert(
            "CropsGrownSincePollination",
            self.crops_grown_since_pollination,
        );
        self.anger.save(out);
    }

    /// `setHasNectar`: carrying nectar resets the no-nectar counter.
    pub fn set_has_nectar(&mut self, has_nectar: bool) {
        if has_nectar {
            self.ticks_without_nectar_since_exiting_hive = 0;
        }
        self.has_nectar = has_nectar;
    }

    /// `dropOffNectar`.
    pub fn drop_off_nectar(&mut self) {
        self.set_has_nectar(false);
        self.crops_grown_since_pollination = 0;
    }

    /// `isTiredOfLookingForNectar`.
    pub fn is_tired_of_looking_for_nectar(&self) -> bool {
        self.ticks_without_nectar_since_exiting_hive > TICKS_WITHOUT_NECTAR_BEFORE_GOING_HOME
    }

    /// `wantsToEnterHive`'s data part: the stay-out countdown, the pollination, the sting and
    /// the nectar (or tiredness or the stay-in-hive attribute). The caller checks the target.
    pub fn wants_to_enter_hive(&self, stay: bool) -> bool {
        self.stay_out_of_hive_countdown <= 0
            && !self.pollinating
            && !self.has_stung
            && (self.has_nectar || self.is_tired_of_looking_for_nectar() || stay)
    }
}

/// `FlyingMoveControl`'s max turn of the bee.
pub const MOVE_MAX_TURN: i32 = 20;

/// The bee's flying tick (the shared flight steer, a 20-degree climb turn, hovering in
/// place): a wanted position turns the bee toward it, sets its pace (flying or walking
/// pace on the ground) and its vertical input; the operation is consumed and gravity
/// goes off before the gap is measured. Idle, only the inputs clear; gravity is left
/// exactly as it was. The bee's own tiny-distance limit keeps its widened
/// single-precision form.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut crate::entity::ai::control::MoveControl,
    _jump: &mut crate::entity::ai::control::JumpControl,
    _nav_done: bool,
) -> bool {
    use crate::entity::ai::goal::flying::clear_flight_inputs;

    match classify_flight_request(cx, moves) {
        FlightRequest::NotABee => false,
        FlightRequest::DriftIdle => {
            clear_flight_inputs(cx);
            true
        }
        FlightRequest::FlyToWanted => {
            fly_toward_wanted(cx, moves);
            true
        }
    }
}

/// What one move-control tick is asked to do: not a bee, an idle drift, or a
/// flight toward the wanted position.
enum FlightRequest {
    NotABee,
    DriftIdle,
    FlyToWanted,
}

/// Classify the request from the species and the operation alone (no writes,
/// so the flying path keeps its consume-then-gravity order afterwards).
fn classify_flight_request(
    cx: &MobCtx<'_>,
    moves: &crate::entity::ai::control::MoveControl,
) -> FlightRequest {
    use crate::entity::ai::control::MoveOperation;

    match (is_bee(&cx.mob().species), moves.operation) {
        (false, _) => FlightRequest::NotABee,
        (true, MoveOperation::MoveTo) => FlightRequest::FlyToWanted,
        (true, _) => FlightRequest::DriftIdle,
    }
}

/// Fly toward the wanted position: consume the operation and lift gravity
/// before the gap is even measured, then steer with the bee's own limits (a
/// twenty-degree turn, the widened tiny-distance limit) or just clear the
/// inputs when the wanted point is that tiny distance away.
#[allow(clippy::cast_precision_loss, reason = "a small constant")]
fn fly_toward_wanted(cx: &mut MobCtx<'_>, moves: &mut crate::entity::ai::control::MoveControl) {
    use crate::entity::ai::control::MoveOperation;
    use crate::entity::ai::goal::flying::{
        HorizontalSpan, apply_flight_plan, clear_flight_inputs, plan_flight_steer,
    };

    moves.operation = MoveOperation::Wait;
    cx.base_mut().no_gravity = true;
    let plan = plan_flight_steer(
        cx,
        moves,
        MOVE_MAX_TURN as f32,
        f64::from(std::f32::consts::PI),
        f64::from(2.500_000_3e-7_f32),
        HorizontalSpan::RootOfSquares,
    );
    match plan {
        Some(plan) => apply_flight_plan(cx, &plan, true),
        None => clear_flight_inputs(cx),
    }
}

/// `Bee`'s hooks: BE overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn move_control_tick(
        &self,
        cx: &mut MobCtx<'_>,
        moves: &mut crate::entity::ai::control::MoveControl,
        jump: &mut crate::entity::ai::control::JumpControl,
        nav_done: bool,
    ) -> bool {
        move_control_tick(cx, moves, jump, nav_done)
    }

    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn constructor_draws(
        &self,
        ai: &mut crate::entity::ai::MobAi,
        e: &mut crate::util::java_random::JavaRandom,
    ) {
        constructor_draws(ai, e);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        _pos: Vec3,
        _yaw: f32,
    ) {
        fin.generic(group);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        reason: crate::hooks::SpawnReason,
        pos: BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, reason, pos)
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut crate::entity::ai::AiCx<'_, '_>,
        _brain: Option<&mut crate::entity::ai::brain::Brain>,
    ) {
        custom_server_ai_step(cx);
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        ai_step(cx);
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        post_tick(cx);
    }

    fn after_hurt(
        &self,
        cx: &mut MobCtx<'_>,
        _source: &crate::living::damage::DamageSource,
        outcome: &crate::living::damage::HurtOutcome,
    ) {
        // `Bee.hurtServer`: `beePollinateGoal.stopPollinating()` — Paper's form
        // stops only when the hurt landed, so the goal's `stop` (nectar past 400
        // successful ticks, the 200-tick locate wait) runs next tick.
        if outcome.hurt {
            set_bee_fields(cx, |data| data.pollinating = false);
        }
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn interact(
        &self,
        cx: &mut MobCtx<'_>,
        player: i32,
        hand: crate::interaction::place_context::Hand,
    ) -> crate::interaction::use_on::InteractionResult {
        interact(cx, player, hand)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        _partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        let type_id = cx.type_id();
        let pos = cx.base().pos;
        let child = super::super::spawn::create(cx.world, type_id, pos);
        super::super::breeding::BreedOffspring::Child(Box::new(child))
    }
}

/// The NBT keys the kind's codec owns.
pub const KEYS: &[&str] = &[
    "hive_pos",
    "flower_pos",
    "HasNectar",
    "HasStung",
    "TicksSincePollination",
    "CannotEnterHiveTicks",
    "CropsGrownSincePollination",
    "anger_end_time",
    "angry_at",
    "AngerTime",
];

/// The synched values the record decides: the flags byte (0 unset) and the anger end time
/// (unset while not positive).
pub fn sync_data(type_id: i32, bee: &BeeData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_FLAGS_ID") {
        let flags = (i8::from(bee.rolling) * FLAG_ROLL)
            | (i8::from(bee.has_stung) * FLAG_HAS_STUNG)
            | (i8::from(bee.has_nectar) * FLAG_HAS_NECTAR);
        if flags == 0 {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Byte(flags.cast_unsigned()));
        }
    }
    if let Some(slot) = index(type_id, "DATA_ANGER_END_TIME") {
        if bee.anger.end_time <= 0 {
            synched.reset(slot);
        } else {
            synched.set(
                slot,
                DataValue::Encoded(bee.anger.end_time.to_be_bytes().to_vec()),
            );
        }
    }
}

/// The bee's sound events: no ambient sound, the bee hurt and death sounds, no step sound.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let _ = mob;
    MobSoundSet {
        ambient: None,
        hurt: super::super::sounds::sound_id("minecraft:entity.bee.hurt"),
        death: super::super::sounds::sound_id("minecraft:entity.bee.death"),
        step: None,
    }
}

/// `Animal.checkAnimalSpawnRules`: the block below is in `#minecraft:animals_spawnable_on`
/// and the position is bright enough (a spawner ignores the ground, a trial spawner the
/// light).
pub fn check_spawn_rules(
    world: &dyn crate::world::BlockWorld,
    reason: crate::hooks::SpawnReason,
    pos: BlockPos,
) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let spawner = matches!(
        reason,
        crate::hooks::SpawnReason::Spawner | crate::hooks::SpawnReason::TrialSpawner
    );
    let ground = crate::blocks::families::state::in_tag(
        world.state(below),
        "minecraft:animals_spawnable_on",
    );
    let light = matches!(reason, crate::hooks::SpawnReason::TrialSpawner)
        || crate::world::light::raw_brightness(world, pos, 0) > 8;
    (spawner || ground) && light
}

/// `isFood`: `#minecraft:bee_food`.
pub fn is_food(item: ItemId) -> bool {
    plank_data::tags::static_tag("minecraft:item", "minecraft:bee_food")
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `Bee.mobInteract`: a bee-food flower whose block gives the bee an effect (the wither
/// rose's wither, the open eyeblossom's poison) applies it and answers success; every
/// other item (a closed eyeblossom is not bee food) passes to the `Animal` super the
/// dispatcher runs. The caller uses up the flower when the result consumes the action
/// (`usePlayerItem`: one item in survival, kept in creative), as with the other
/// feedings.
pub fn interact(
    cx: &mut MobCtx<'_>,
    player: i32,
    hand: crate::interaction::place_context::Hand,
) -> crate::interaction::use_on::InteractionResult {
    use crate::interaction::use_on::{InteractionResult, SwingSource};
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if !is_food(item) {
        return InteractionResult::Pass;
    }
    let (effect_name, duration) = match item.name() {
        "minecraft:wither_rose" => ("minecraft:wither", 40),
        "minecraft:open_eyeblossom" => ("minecraft:poison", 25),
        _ => return InteractionResult::Pass,
    };
    if let Some(effect_id) = plank_data::effects::mob_effect_id(effect_name) {
        let instance =
            crate::living::effects::MobEffectInstance::new(u32::from(effect_id), duration, 0);
        let id = cx.id;
        super::super::living::with_living(cx.world, id, |state, ctx| {
            crate::living::effects::add_effect(state, ctx, instance);
        });
    }
    InteractionResult::Success(SwingSource::Client)
}

/// The bee fields of the mob in `cx`.
pub fn bee_data(cx: &MobCtx<'_>) -> Option<BeeData> {
    match &cx.mob().species {
        Species::Bee(data) => Some(data.clone()),
        _ => None,
    }
}

/// Changes the bee fields of the mob in `cx`.
pub fn set_bee_fields(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut BeeData)) {
    if let Species::Bee(data) = &mut cx.mob_mut().species {
        f(data);
    }
}

/// Whether the species is the bee.
pub fn is_bee(species: &Species) -> bool {
    matches!(species, Species::Bee(_))
}

/// `isTooFarAway`: farther than 48 blocks from the bee's block position.
pub fn is_too_far_away(pos: Vec3, target: BlockPos) -> bool {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor of a coordinate in the world's range"
    )]
    let bee = BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    let (dx, dy, dz) = (
        i64::from(target.x - bee.x),
        i64::from(target.y - bee.y),
        i64::from(target.z - bee.z),
    );
    dx * dx + dy * dy + dz * dz >= i64::from(TOO_FAR_DISTANCE) * i64::from(TOO_FAR_DISTANCE)
}

/// `dropHive`: forget the hive and wait before locating another.
pub fn drop_hive(cx: &mut MobCtx<'_>) {
    set_bee_fields(cx, |data| {
        data.hive_pos = None;
        data.remaining_cooldown_before_locating_new_hive = COOLDOWN_BEFORE_LOCATING_NEW_HIVE;
    });
}

/// `dropFlower`: forget the flower; the retry cooldown is drawn from the entity random.
pub fn drop_flower(cx: &mut MobCtx<'_>) {
    let retry = cx.e().next_int_in_range(
        MIN_FIND_FLOWER_RETRY_COOLDOWN,
        MAX_FIND_FLOWER_RETRY_COOLDOWN,
    );
    set_bee_fields(cx, |data| {
        data.flower_pos = None;
        data.remaining_cooldown_before_locating_new_flower = retry;
    });
}

/// `isHiveValid`: a hive position close enough on a `#minecraft:beehives` block with a live
/// beehive block entity.
pub fn is_hive_valid(
    world: &mut dyn crate::world::BlockWorld,
    pos: Vec3,
    hive: Option<BlockPos>,
) -> bool {
    let Some(hive) = hive else {
        return false;
    };
    !is_too_far_away(pos, hive)
        && crate::blocks::families::state::in_tag(world.state(hive), "minecraft:beehives")
        && crate::block_entity::ensure(world, hive).is_some()
}

/// `doesHiveHaveSpace`: a live hive that is not full.
pub fn hive_has_space(world: &mut dyn crate::world::BlockWorld, hive: BlockPos) -> bool {
    if crate::block_entity::ensure(world, hive).is_none() {
        return false;
    }
    world
        .context_ref()
        .block_entities
        .get(hive)
        .is_some_and(|live| match &live.state {
            crate::block_entity::LiveState::Beehive(hive) => !hive.is_full(),
            _ => false,
        })
}

/// `registerGoals` in insertion order: the shared goals plus the bee's own (the class names
/// and priorities the trace oracle pins).
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, type_id: i32) {
    use crate::entity::ai::goal::GoalKind;
    use crate::entity::ai::goal::animal::{BreedGoal, FollowParentGoal, TemptGoal};
    use crate::entity::ai::goal::combat::{MeleeAttackGoal, MeleeKind};
    use crate::entity::ai::goal::movement::FloatGoal;
    use crate::entity::ai::goal::target::{
        EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal,
    };
    use goals::{
        BeeGoal, EnterHiveGoal, GoToHiveGoal, GoToKnownFlowerGoal, GrowCropGoal, LocateHiveGoal,
        PollinateGoal, ValidateFlowerGoal, ValidateHiveGoal, WanderGoal,
    };
    let _ = type_id;
    // The `Bee` constructor's flying navigation: no doors, no floating, and its maluses.
    ai.navigation.set_can_open_doors(false);
    ai.navigation.set_can_float(false);
    for (path_type, malus) in [
        (crate::entity::ai::path::types::PathType::Fire, -1.0),
        (crate::entity::ai::path::types::PathType::Water, -1.0),
        (crate::entity::ai::path::types::PathType::WaterBorder, 16.0),
        (crate::entity::ai::path::types::PathType::Cocoa, -1.0),
        (crate::entity::ai::path::types::PathType::Fence, -1.0),
    ] {
        ai.navigation.set_malus(path_type, malus);
    }
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(
        0,
        GoalKind::Bee(BeeGoal::Attack(MeleeAttackGoal::new(
            MeleeKind::Plain,
            1.4,
            true,
        ))),
    );
    goals.add(1, GoalKind::Bee(BeeGoal::EnterHive(EnterHiveGoal)));
    goals.add(2, GoalKind::Breed(BreedGoal::new(1.0)));
    goals.add(
        3,
        GoalKind::Tempt(TemptGoal::for_tag(1.25, "minecraft:bee_food", false)),
    );
    goals.add(
        3,
        GoalKind::Bee(BeeGoal::ValidateHive(ValidateHiveGoal::default())),
    );
    goals.add(
        3,
        GoalKind::Bee(BeeGoal::ValidateFlower(ValidateFlowerGoal::default())),
    );
    goals.add(
        4,
        GoalKind::Bee(BeeGoal::Pollinate(PollinateGoal::default())),
    );
    goals.add(5, GoalKind::FollowParent(FollowParentGoal::new(1.25)));
    goals.add(5, GoalKind::Bee(BeeGoal::LocateHive(LocateHiveGoal)));
    goals.add(5, GoalKind::Bee(BeeGoal::GoToHive(GoToHiveGoal)));
    goals.add(
        6,
        GoalKind::Bee(BeeGoal::GoToKnownFlower(GoToKnownFlowerGoal)),
    );
    goals.add(7, GoalKind::Bee(BeeGoal::GrowCrop(GrowCropGoal)));
    goals.add(8, GoalKind::Bee(BeeGoal::Wander(WanderGoal)));
    goals.add(9, GoalKind::Float(float));
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::Bee(BeeGoal::HurtByOther(
            HurtByTargetGoal::new(Vec::new()).alert_others(Vec::new()),
        )),
    );
    targets.add(
        2,
        GoalKind::Bee(BeeGoal::BecomeAngryTarget(
            NearestAttackableTargetGoal::simple(EntityClass::Player, true),
        )),
    );
    targets.add(
        3,
        GoalKind::ResetUniversalAnger(crate::entity::mob::anger::ResetUniversalAngerGoal::new(
            true,
        )),
    );
}

/// The registerGoals draws of the validate goals, in vanilla's order. The bee's own
/// flower-locate wait is drawn afterwards with the species fields at creation (the
/// spawn path), so the three draws keep their official relative order.
pub fn constructor_draws(
    ai: &mut crate::entity::ai::MobAi,
    e: &mut crate::util::java_random::JavaRandom,
) {
    let hive_cooldown = 20 + e.next_int(21);
    let flower_cooldown = 20 + e.next_int(21);
    for wrapped in &mut ai.goals.goals {
        if let crate::entity::ai::goal::GoalKind::Bee(goal) = &mut wrapped.goal {
            match goal {
                BeeGoal::ValidateHive(goal) => goal.cooldown = hive_cooldown,
                BeeGoal::ValidateFlower(goal) => goal.cooldown = flower_cooldown,
                _ => {}
            }
        }
    }
}

/// `customServerAiStep`: count the underwater ticks (drowning past twenty), run
/// the sting's death countdown, then the no-nectar counter and the persistent
/// anger update, in that order.
pub fn custom_server_ai_step(cx: &mut crate::entity::ai::AiCx<'_, '_>) {
    let Some(state) = bee_data(cx.mob) else {
        return;
    };
    if submerged_tick_count(cx.mob, &state) > 20 {
        let me = crate::entity::EntityRef::Stored(cx.mob.id);
        let source = crate::living::damage::DamageSource::of("minecraft:drown");
        let _ = cx.mob.hurt(me, &source, 1.0);
    }
    run_sting_countdown(cx, &state);
    tend_nectar_clock_and_anger(cx, &state);
}

/// Advance the underwater counter for this tick (reset when dry) and report the
/// submerged count, written before the caller tests it against the limit.
fn submerged_tick_count(mob: &mut MobCtx<'_>, state: &BeeData) -> i32 {
    let in_water = mob.base().physics.in_water;
    set_bee_fields(mob, |data| {
        if in_water {
            data.under_water_ticks += 1;
        } else {
            data.under_water_ticks = 0;
        }
    });
    if in_water {
        state.under_water_ticks + 1
    } else {
        0
    }
}

/// Advance the sting counter (unstung bees skip it); every fifth tick draws
/// against the shrinking remaining countdown, and a hit hurts for the bee's
/// whole remaining health.
fn run_sting_countdown(cx: &mut crate::entity::ai::AiCx<'_, '_>, state: &BeeData) {
    if !state.has_stung {
        return;
    }
    let since = state.time_since_sting + 1;
    set_bee_fields(cx.mob, |data| data.time_since_sting = since);
    if since % 5 != 0 {
        return;
    }
    let bound = (STING_DEATH_COUNTDOWN - since).clamp(1, STING_DEATH_COUNTDOWN);
    if cx.mob.e().next_int(bound) == 0 {
        let health = cx.mob.mob().living.health;
        let me = crate::entity::EntityRef::Stored(cx.mob.id);
        let source = crate::living::damage::DamageSource::of("minecraft:generic");
        let _ = cx.mob.hurt(me, &source, health);
    }
}

/// Advance the no-nectar counter when the bee carries none, then run the
/// persistent anger update.
fn tend_nectar_clock_and_anger(cx: &mut crate::entity::ai::AiCx<'_, '_>, state: &BeeData) {
    if !state.has_nectar {
        set_bee_fields(cx.mob, |data| {
            data.ticks_without_nectar_since_exiting_hive += 1;
        });
    }
    anger::update_persistent_anger(cx.mob, false);
}

/// `aiStep`'s server tail: ease the three countdowns, refresh the rolling
/// flag, and every twentieth tick drop a hive position that stopped holding a
/// hive.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let Some(state) = bee_data(cx) else {
        return;
    };
    ease_bee_countdowns(cx, &state);
    refresh_rolling_flag(cx, &state);
    drop_hive_when_due(cx, &state);
}

/// `Bee.tick`'s falling-nectar particles, after the living tick: a nectar bee that
/// grew fewer than ten crops draws one of its own floats; under 0.05 it sheds one
/// or two drips, each placed by two level-random doubles around the bee's middle.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    use crate::loot::random::RandomSource;
    use crate::world::events::{Particle, WorldEvent};

    let Some(state) = bee_data(cx) else {
        return;
    };
    if !state.has_nectar || state.crops_grown_since_pollination >= MAX_CROPS_GROWABLE {
        return;
    }
    if cx.e().next_float() >= 0.05 {
        return;
    }
    let particle = Particle::Simple(
        plank_data::registry::static_registry("minecraft:particle_type")
            .and_then(|registry| registry.id_of("minecraft:falling_nectar"))
            .unwrap_or(0),
    );
    let pos = cx.base().pos;
    let y = pos.y + f64::from(cx.base().height) * 0.5;
    for _ in 0..=cx.e().next_int(2) {
        let dx = cx.world.context().random.next_double();
        let dz = cx.world.context().random.next_double();
        let at = [(pos.x - 0.3) + dx * 0.6, y, (pos.z - 0.3) + dz * 0.6];
        cx.world.context().events.push(WorldEvent::Particles {
            particle,
            override_limiter: false,
            always_show: false,
            pos: at,
            dist: [0.0; 3],
            max_speed: [0.0; 3],
            count: 1,
        });
    }
}

/// Ease the stay-out and both locate countdowns by one tick, never below zero,
/// written back in that field order.
fn ease_bee_countdowns(cx: &mut MobCtx<'_>, state: &BeeData) {
    let stay_out = (state.stay_out_of_hive_countdown - 1).max(0);
    let hive_wait = (state.remaining_cooldown_before_locating_new_hive - 1).max(0);
    let flower_wait = (state.remaining_cooldown_before_locating_new_flower - 1).max(0);
    set_bee_fields(cx, |data| {
        data.stay_out_of_hive_countdown = stay_out;
        data.remaining_cooldown_before_locating_new_hive = hive_wait;
        data.remaining_cooldown_before_locating_new_flower = flower_wait;
    });
}

/// The rolling flag is set exactly while the bee is angry, has not stung, and
/// its target stands within two blocks.
fn refresh_rolling_flag(cx: &mut MobCtx<'_>, state: &BeeData) {
    let angry = anger::is_angry(cx);
    let target_close = cx.target().is_some_and(|target| {
        cx.living(target)
            .is_some_and(|facts| dist_sqr(cx.base().pos, facts.pos) < 4.0)
    });
    let rolling = angry && !state.has_stung && target_close;
    set_bee_fields(cx, |data| data.rolling = rolling);
}

/// On every twentieth tick, forget the remembered hive when it no longer
/// holds a valid hive.
fn drop_hive_when_due(cx: &mut MobCtx<'_>, state: &BeeData) {
    if cx.base().tick_count % 20 != 0 {
        return;
    }
    let pos = cx.base().pos;
    if !is_hive_valid(cx.world.as_dyn_mut(), pos, state.hive_pos) {
        set_bee_fields(cx, |data| data.hive_pos = None);
    }
}

/// `Bee.getWalkTargetValue(pos)`: an air block is worth 10, everything else 0 (the bee
/// overrides the animal's grass-and-light value). `None` for another mob.
pub fn walk_target_value(cx: &MobCtx<'_>, pos: BlockPos) -> Option<f32> {
    if !is_bee(&cx.mob().species) {
        return None;
    }
    Some(if plank_data::blocks::is_air(cx.world.state(pos)) {
        10.0
    } else {
        0.0
    })
}

/// The squared distance between two positions.
fn dist_sqr(a: Vec3, b: Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

#[cfg(test)]
mod tests;

/// `Bee.doHurtTarget`, `None` for another mob: the attack damage as a whole number with the
/// `sting` source (no weapon damage, no extra knockback) and, on a hit, the post-attack
/// effects, one more stinger in the victim, the poison by difficulty (10 s normal, 18 s hard,
/// none otherwise), the stung flag, the anger dropped and the sting sound.
pub fn do_hurt_target(cx: &mut MobCtx<'_>, target: crate::entity::EntityRef) -> Option<bool> {
    cx.entity()?;
    if !matches!(cx.mob().species, Species::Bee(_)) {
        return None;
    }
    let mut source = crate::living::damage::DamageSource::of("minecraft:sting");
    let me = crate::entity::EntityRef::Stored(cx.id);
    source.direct = Some(me);
    source.causing = Some(me);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "vanilla's (int) attack damage"
    )]
    let damage = cx.attribute(names::ATTACK_DAMAGE) as i32 as f32;
    if !cx.hurt(target, &source, damage).hurt {
        return Some(false);
    }
    let weapon = cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).clone();
    crate::entity::mob::attack::post_attack(cx, target, &weapon, &source);
    add_stinger(cx, target);
    after_sting(cx, target);
    Some(true)
}

/// `setStingerCount(count + 1)` of a living victim.
fn add_stinger(cx: &mut MobCtx<'_>, target: crate::entity::EntityRef) {
    match target {
        crate::entity::EntityRef::Player(player) => cx.players.apply(
            &mut *cx.world,
            player,
            crate::entity::players::PlayerChange::AddStinger,
        ),
        crate::entity::EntityRef::Stored(id) => {
            let Some(entity) = cx.world.context().entities.get_mut(id) else {
                return;
            };
            let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
                return;
            };
            mob.living.stinger_count += 1;
            let count = mob.living.stinger_count;
            if let Some(slot) =
                crate::entity::data::index(entity.base.type_id, "DATA_STINGER_COUNT_ID")
            {
                entity
                    .base
                    .data
                    .set(slot, crate::entity::data::DataValue::Int(count));
            }
        }
    }
}

/// The sting's effects on the victim and the bee.
fn after_sting(cx: &mut MobCtx<'_>, target: crate::entity::EntityRef) {
    let difficulty = cx.world.context_ref().environment.difficulty;
    let poison_seconds = match difficulty {
        2 => POISON_SECONDS_NORMAL,
        3 => POISON_SECONDS_HARD,
        _ => 0,
    };
    if poison_seconds > 0
        && let Some(effect) = plank_data::effects::mob_effect_id("minecraft:poison")
    {
        let instance = crate::living::effects::MobEffectInstance::new(
            u32::from(effect),
            poison_seconds * 20,
            0,
        );
        match target {
            crate::entity::EntityRef::Player(player) => {
                let source = Some(crate::entity::EntityRef::Stored(cx.id));
                cx.players.apply(
                    &mut *cx.world,
                    player,
                    crate::entity::players::PlayerChange::AddEffect {
                        effect: instance,
                        source,
                    },
                );
            }
            crate::entity::EntityRef::Stored(id) => {
                let living = matches!(
                    cx.world.context_ref().entities.get(id).map(|e| &e.kind),
                    Some(crate::entity::EntityKind::Mob(_))
                );
                if living {
                    super::super::living::with_living(&mut *cx.world, id, |state, ctx| {
                        crate::living::effects::add_effect(state, ctx, instance);
                    });
                }
            }
        }
    }
    set_bee_fields(cx, |data| {
        data.has_stung = true;
        data.time_since_sting = 0;
    });
    anger::stop_being_angry(cx);
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.bee.sting") {
        cx.sound(sound, 1.0, 1.0);
    }
}
