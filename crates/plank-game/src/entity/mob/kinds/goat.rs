//! `minecraft:goat` (M11d GT): the kind's state, codec, synched flags, finalize, brain,
//! milking, horn dropping and breeding.
//!
//! **Saved keys** ([`GoatData`], [`KEYS`]): `IsScreamingGoat` (false), `HasLeftHorn` (true)
//! and `HasRightHorn` (true). The head-lowering counters and the long-jumping pose are
//! runtime state.
//!
//! **Synched values** ([`sync_data`]): the three booleans of slots 18 to 20; a value equal to
//! its slot's default stays unset.
//!
//! **Spawn** (`Hooks::finalize`): `GoatAi.initMemories` (long jump and ram cooldowns from
//! `L`), the screaming roll, the attack damage of the age, a 10% unihorn roll, then the
//! ageable and `Mob` parts. `check_spawn_rules` needs `#minecraft:goats_spawnable_on` below
//! and bright enough (a trial spawner ignores the light).
//!
//! **Interact** ([`interact`]): an adult with a bucket in hand is milked (the shared
//! bucket-fill hook, the milk sound at the player); then the breeding core, whose eating
//! sound is the goat's ([`super::play_eating_sound`]).
//!
//! **Brain** ([`ai`]): `GoatAi`'s sensors and activities.
//!
//! Known differences: the fall damage reduction (10) has no hook; the head-lowering
//! animation and the ramming head rotation are server state only, with no entity events.

use plank_items::{ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::hooks::{Decision, SpawnReason};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::loot::random::RandomSource;
use crate::world::events::SoundSource;
use crate::world::light;

pub mod ai;

/// `Goat.GOAT_SCREAMING_CHANCE`.
pub const SCREAMING_CHANCE: f64 = 0.02;
/// `Goat.UNIHORN_CHANCE`.
pub const UNIHORN_CHANCE: f32 = 0.1;
/// `GoatAi.TIME_BETWEEN_LONG_JUMPS`: 600 to 1200 ticks.
pub const TIME_BETWEEN_LONG_JUMPS: (i32, i32) = (600, 1200);
/// `GoatAi.TIME_BETWEEN_RAMS`: 600 to 6000 ticks.
pub const TIME_BETWEEN_RAMS: (i32, i32) = (600, 6000);
/// `GoatAi.TIME_BETWEEN_RAMS_SCREAMER`: 100 to 300 ticks.
pub const TIME_BETWEEN_RAMS_SCREAMER: (i32, i32) = (100, 300);

/// `Goat`'s fields: the three saved flags and the runtime pose state.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the three flags are independent vanilla synched values"
)]
pub struct GoatData {
    /// `DATA_IS_SCREAMING_GOAT`.
    pub screaming: bool,
    /// `DATA_HAS_LEFT_HORN`.
    pub has_left_horn: bool,
    /// `DATA_HAS_RIGHT_HORN`.
    pub has_right_horn: bool,
    /// `isLoweringHead` (not saved): the ram windup's head drop.
    pub lowering_head: bool,
    /// `lowerHeadTick` (not saved): counts up while lowering, down twice as fast after.
    pub lower_head_tick: i32,
    /// The `LONG_JUMPING` pose (not saved): the box is scaled by 0.7.
    pub long_jumping: bool,
}

impl Default for GoatData {
    fn default() -> Self {
        Self {
            screaming: false,
            has_left_horn: true,
            has_right_horn: true,
            lowering_head: false,
            lower_head_tick: 0,
            long_jumping: false,
        }
    }
}

impl GoatData {
    /// `readAdditionalSaveData`'s species part: the three flags with their defaults.
    pub fn load(&mut self, nbt: &Compound) {
        self.screaming = nbt.boolean("IsScreamingGoat").unwrap_or(false);
        self.has_left_horn = nbt.boolean("HasLeftHorn").unwrap_or(true);
        self.has_right_horn = nbt.boolean("HasRightHorn").unwrap_or(true);
    }

    /// `addAdditionalSaveData`'s species part, in source order.
    pub fn save(&self, out: &mut Compound) {
        out.insert("IsScreamingGoat", self.screaming);
        out.insert("HasLeftHorn", self.has_left_horn);
        out.insert("HasRightHorn", self.has_right_horn);
    }
}

/// `Goat`'s hooks: GT overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        ai::register_goals(ai, type_id);
    }

    fn constructor_draws(
        &self,
        ai: &mut crate::entity::ai::MobAi,
        _e: &mut crate::util::java_random::JavaRandom,
    ) {
        // `Goat`'s constructor: powder snow is impassable (no draw).
        ai.navigation
            .set_malus(crate::entity::ai::path::types::PathType::PowderSnow, -1.0);
        ai.navigation.set_malus(
            crate::entity::ai::path::types::PathType::OnTopOfPowderSnow,
            -1.0,
        );
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        _pos: Vec3,
        _yaw: f32,
    ) {
        finalize(fin, group);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        reason: SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, reason, pos)
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut crate::entity::ai::AiCx<'_, '_>,
        brain: Option<&mut crate::entity::ai::brain::Brain>,
    ) {
        custom_server_ai_step(cx, brain);
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        ai_step(cx);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds(mob)
    }

    fn is_food(&self, item: ItemId) -> bool {
        is_food(item)
    }

    fn experience_reward(&self, cx: &mut MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn max_head_yaw(&self, _mob: &Mob) -> f32 {
        // `Goat.getMaxHeadYRot`.
        15.0
    }

    fn get_breed_offspring(
        &self,
        cx: &mut MobCtx<'_>,
        partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        get_breed_offspring(cx, partner)
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["IsScreamingGoat", "HasLeftHorn", "HasRightHorn"];

/// The synched values the record decides: the screaming and horn flags, their defaults
/// unset.
pub fn sync_data(type_id: i32, data: &GoatData, synched: &mut SynchedData) {
    for (name, value) in [
        ("DATA_IS_SCREAMING_GOAT", data.screaming),
        ("DATA_HAS_LEFT_HORN", data.has_left_horn),
        ("DATA_HAS_RIGHT_HORN", data.has_right_horn),
    ] {
        if let Some(slot) = index(type_id, name) {
            synched.set_typed(type_id, slot, DataValue::Boolean(value));
        }
    }
}

/// `Goat.finalizeSpawn`: the brain memories, the screaming roll, the age's attack damage,
/// the unihorn roll, then the ageable and `Mob` parts.
fn finalize(fin: &mut Finalize<'_, '_>, group: &mut SpawnGroupData) {
    // `GoatAi.initMemories(this, random)`.
    let long_jump = {
        let (min, max) = TIME_BETWEEN_LONG_JUMPS;
        fin.l().next_int_between_inclusive(min, max)
    };
    let ram = {
        let (min, max) = TIME_BETWEEN_RAMS;
        fin.l().next_int_between_inclusive(min, max)
    };
    if let Some(ai) = fin.mob.ai.as_deref_mut()
        && let Some(brain) = ai.brain.as_deref_mut()
    {
        brain
            .memories
            .set(MemoryId::LongJumpCooldownTicks, MemoryValue::Int(long_jump));
        brain
            .memories
            .set(MemoryId::RamCooldownTicks, MemoryValue::Int(ram));
    }
    // `setScreamingGoat(random.nextDouble() < 0.02)`.
    let screaming = fin.l().next_double() < SCREAMING_CHANCE;
    if let Species::Goat(data) = &mut fin.mob.species {
        data.screaming = screaming;
    }
    // `ageBoundaryReached()`: the attack damage of the age.
    age_boundary_reached(fin.mob);
    // `if (!this.isBaby() && random.nextFloat() < 0.1F)`: the unihorn roll (the float is
    // always drawn here, before the ageable part; the boolean only when it hits).
    if !fin.mob.is_baby() && fin.l().next_float() < UNIHORN_CHANCE {
        let left = fin.l().next_boolean();
        if let Species::Goat(data) = &mut fin.mob.species {
            if left {
                data.has_left_horn = false;
            } else {
                data.has_right_horn = false;
            }
        }
    }
    fin.ageable(group);
    fin.mob_part();
}

/// `Goat.ageBoundaryReached`: the attack damage base is 1 for a baby, 2 otherwise. The
/// attribute instance is created (and so saved) by this read.
pub fn age_boundary_reached(mob: &mut Mob) {
    if !matches!(mob.species, Species::Goat(_)) {
        return;
    }
    let damage = if mob.is_baby() { 1.0 } else { 2.0 };
    // Paper saves the attribute instances in a hash order: for the goat's set, follow range
    // comes before attack damage, so its instance is created first.
    mob.living.attributes.touch("minecraft:follow_range");
    mob.living.attributes.touch("minecraft:attack_damage");
    mob.living
        .attributes
        .set_base("minecraft:attack_damage", damage);
}

/// `Goat.checkGoatSpawnRules`: `#minecraft:goats_spawnable_on` below and bright enough (a
/// trial spawner skips the light).
pub fn check_spawn_rules(
    world: &dyn crate::world::BlockWorld,
    reason: SpawnReason,
    pos: plank_types::BlockPos,
) -> bool {
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    crate::blocks::families::state::in_static_tag(
        world.state(below),
        "minecraft:goats_spawnable_on",
    ) && (matches!(reason, SpawnReason::TrialSpawner) || light::raw_brightness(world, pos, 0) > 8)
}

/// `Goat.mobInteract`: milking, then the breeding core.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() != "minecraft:bucket" || cx.mob().is_baby() {
        return InteractionResult::Pass;
    }
    let event = crate::hooks::BucketFill {
        player: super::cow::player_ref(cx, player),
        entity: Some(crate::entity::EntityRef::Stored(cx.id)),
        pos: Some(cx.base().block_pos()),
        bucket: crate::hooks::ItemRef {
            item: "minecraft:bucket",
            count: 1,
        },
        result: crate::hooks::ItemRef {
            item: "minecraft:milk_bucket",
            count: 1,
        },
        main_hand: hand == Hand::Main,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    // Paper's `PlayerBucketFillEvent` starts cancelled where the player may not interact at
    // the animal's cell.
    let refused =
        !crate::interaction::use_on::can_build(cx.world.as_dyn(), player, cx.base().block_pos());
    if refused
        || matches!(
            hooks.ask(|hooks| hooks.bucket_fill(scope, &event)),
            Decision::Cancel
        )
    {
        cx.resync_held();
        return InteractionResult::Pass;
    }
    let screaming = matches!(&cx.mob().species, Species::Goat(data) if data.screaming);
    let sound = if screaming {
        "minecraft:entity.goat.screaming.milk"
    } else {
        "minecraft:entity.goat.milk"
    };
    let at = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .map(|facts| facts.feet);
    if let (Some(pos), Some(sound)) = (at, super::super::sounds::sound_id(sound)) {
        cx.world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::Sound {
                sound,
                source: SoundSource::Players,
                pos,
                volume: 1.0,
                pitch: 1.0,
                except: Some(player),
            });
    }
    if let Some(id) = plank_items::ItemId::from_name("minecraft:milk_bucket") {
        cx.fill_held(plank_items::ItemStack::of(id, 1), true);
    }
    InteractionResult::Success(SwingSource::Client)
}

/// `Goat.getAmbientSound`, `getHurtSound`, `getDeathSound` and the step sound: the screaming
/// variants for a screaming goat.
pub fn sounds(mob: &Mob) -> super::super::sounds::MobSoundSet {
    use super::super::sounds::sound_id;
    let screaming = matches!(&mob.species, Species::Goat(data) if data.screaming);
    let prefix = if screaming {
        "minecraft:entity.goat.screaming"
    } else {
        "minecraft:entity.goat"
    };
    super::super::sounds::MobSoundSet {
        ambient: sound_id(&format!("{prefix}.ambient")),
        hurt: sound_id(&format!("{prefix}.hurt")),
        death: sound_id(&format!("{prefix}.death")),
        step: sound_id("minecraft:entity.goat.step"),
    }
}

/// `Goat.isFood`: `#minecraft:goat_food`.
pub fn is_food(item: ItemId) -> bool {
    plank_data::tags::static_tag("minecraft:item", "minecraft:goat_food")
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `Goat.playEatingSound`: the screaming or regular eat sound at the mob, its pitch drawn
/// from the level random (0.8 to 1.2).
pub fn play_eating_sound(cx: &mut MobCtx<'_>) {
    let screaming = matches!(&cx.mob().species, Species::Goat(data) if data.screaming);
    let sound = if screaming {
        "minecraft:entity.goat.screaming.eat"
    } else {
        "minecraft:entity.goat.eat"
    };
    let pitch = 0.8 + cx.l().next_float() * 0.4;
    if let Some(sound) = super::super::sounds::sound_id(sound) {
        cx.sound(sound, 1.0, pitch);
    }
}

/// `Goat.getBreedOffspring`: the child's brain cooldowns and its screaming flag.
pub fn get_breed_offspring(
    cx: &mut MobCtx<'_>,
    partner: i32,
) -> super::super::breeding::BreedOffspring {
    use super::super::breeding::BreedOffspring;
    let Some(own) = goat_data(cx) else {
        return BreedOffspring::Generic;
    };
    let partner_goat = cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|entity| &entity.kind)
        .and_then(|kind| match kind {
            crate::entity::EntityKind::Mob(mob) => match &mob.species {
                Species::Goat(data) => Some(data.clone()),
                _ => None,
            },
            _ => None,
        });
    let type_id = cx.type_id();
    let pos = cx.base().pos;
    let mut child = super::super::spawn::create(cx.world, type_id, pos);
    // `GoatAi.initMemories(newGoat, level.getRandom())`.
    let long_jump = {
        let (min, max) = TIME_BETWEEN_LONG_JUMPS;
        cx.l().next_int_between_inclusive(min, max)
    };
    let ram = {
        let (min, max) = TIME_BETWEEN_RAMS;
        cx.l().next_int_between_inclusive(min, max)
    };
    // `(nextBoolean() ? this : partner).isScreamingGoat() || nextDouble() < 0.02`: the double
    // only when the chosen parent is not screaming.
    let first = cx.l().next_boolean();
    let parent_screaming = if first {
        own.screaming
    } else {
        partner_goat.as_ref().is_some_and(|data| data.screaming)
    };
    let screaming = parent_screaming || cx.l().next_double() < SCREAMING_CHANCE;
    if let crate::entity::EntityKind::Mob(child_mob) = &mut child.kind {
        if let Some(brain) = child_mob
            .ai
            .as_deref_mut()
            .and_then(|ai| ai.brain.as_deref_mut())
        {
            brain
                .memories
                .set(MemoryId::LongJumpCooldownTicks, MemoryValue::Int(long_jump));
            brain
                .memories
                .set(MemoryId::RamCooldownTicks, MemoryValue::Int(ram));
        }
        if let Species::Goat(data) = &mut child_mob.species {
            data.screaming = screaming;
        }
        sync_data(type_id, &goat_of_mob(child_mob), &mut child.base.data);
    }
    BreedOffspring::Child(Box::new(child))
}

/// `Goat.aiStep`'s head-lowering counter before the living tick.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let Some(data) = goat_of_mut(cx) else {
        return;
    };
    if data.lowering_head {
        data.lower_head_tick += 1;
    } else {
        data.lower_head_tick -= 2;
    }
    data.lower_head_tick = data.lower_head_tick.clamp(0, 20);
}

/// `Goat.customServerAiStep`: the brain tick, then the activity update.
pub fn custom_server_ai_step(
    cx: &mut crate::entity::ai::AiCx<'_, '_>,
    brain: Option<&mut crate::entity::ai::brain::Brain>,
) {
    if let Some(brain) = brain {
        brain.tick(cx);
        ai::update_activity(brain);
    }
}

/// `setLoweringHead` / `handleEntityEvent(58/59)`: the head drop of the ram windup.
pub fn set_lowering_head(cx: &mut MobCtx<'_>, lowering: bool) {
    if let Some(data) = goat_of_mut(cx) {
        data.lowering_head = lowering;
    }
}

/// `Goat.dropHorn`: drops one horn item (with motion) and clears its flag.
pub fn drop_horn(cx: &mut MobCtx<'_>) -> bool {
    if cx.mob().is_baby() {
        return false;
    }
    let Some(horn_record) = goat_data(cx) else {
        return false;
    };
    let (left_horn_present, right_horn_present) =
        (horn_record.has_left_horn, horn_record.has_right_horn);
    if !left_horn_present && !right_horn_present {
        return false;
    }
    // The side is settled before the flag clears: a lone horn goes without a draw,
    // and only a pair spends the boolean (true meaning the left horn).
    let drops_left_horn = match (left_horn_present, right_horn_present) {
        (false, true | false) => false,
        (true, false) => true,
        (true, true) => cx.e().next_boolean(),
    };
    if let Some(record) = goat_of_mut(cx) {
        if drops_left_horn {
            record.has_left_horn = false;
        } else {
            record.has_right_horn = false;
        }
    }
    let cleared_record = goat_data(cx).unwrap_or_default();
    let goat_type_id = cx.type_id();
    if let Some(entity) = cx.world.context().entities.get_mut(cx.id)
        && matches!(&entity.kind, crate::entity::EntityKind::Mob(_))
    {
        sync_data(goat_type_id, &cleared_record, &mut entity.base.data);
    }
    let horn_stack = create_horn(cx);
    let body_pos = cx.base().pos;
    let toss_motion = horn_toss_motion(cx.e());
    spawn_horn_item(cx.world, body_pos, horn_stack, toss_motion);
    true
}

/// The tossed horn's motion: three draws from `E`, sideways, up, sideways.
fn horn_toss_motion(random: &mut crate::util::java_random::JavaRandom) -> Vec3 {
    let sideways_x = random_between(random, -0.2, 0.2);
    let upward_velocity = random_between(random, 0.3, 0.7);
    let sideways_z = random_between(random, -0.2, 0.2);
    Vec3::new(sideways_x, upward_velocity, sideways_z)
}

/// `Mth.randomBetween(random, min, max)`: `min + nextFloat × (max − min)`, a float widened.
fn random_between(random: &mut crate::util::java_random::JavaRandom, min: f32, max: f32) -> f64 {
    f64::from(min + random.next_float() * (max - min))
}

/// `Goat.createHorn`: a random seeded with the UUID's hash code picks an instrument from the
/// regular or the screaming goat horn tag.
pub fn create_horn(cx: &mut MobCtx<'_>) -> ItemStack {
    use plank_items::components::{ComponentType, ComponentValue};
    use plank_items::registry::{Holder, Instruments, Ref};

    let Some(horn) = ItemId::from_name("minecraft:goat_horn") else {
        return ItemStack::EMPTY;
    };
    let mut stack = ItemStack::of(horn, 1);
    let screaming = matches!(&cx.mob().species, Species::Goat(data) if data.screaming);
    let tag = if screaming {
        "minecraft:screaming_goat_horns"
    } else {
        "minecraft:regular_goat_horns"
    };
    let uuid_hash = uuid_hash_code(cx.base().uuid);
    let mut random = crate::loot::random::LegacyRandom::new(i64::from(uuid_hash));
    let instrument =
        plank_data::tags::registry_tag("minecraft:instrument", tag).and_then(|entries| {
            if entries.ids.is_empty() {
                return None;
            }
            let index =
                usize::try_from(random.next_int_bounded(i32::try_from(entries.ids.len()).ok()?))
                    .ok()?;
            entries.ids.get(index).copied()
        });
    if let Some(id) = instrument
        && let Some(reference) = Ref::<Instruments>::from_id(id)
    {
        stack.set(
            ComponentType::INSTRUMENT,
            ComponentValue::Instrument(std::sync::Arc::new(Holder::Reference(reference))),
        );
    }
    stack
}

/// `UUID.hashCode()`: the XOR of the four 32-bit quarters of the two longs.
fn uuid_hash_code(uuid: u128) -> i32 {
    #[allow(clippy::cast_possible_truncation, reason = "the 32-bit quarters")]
    let quarters = [
        (uuid >> 96) as u32,
        (uuid >> 64) as u32,
        (uuid >> 32) as u32,
        uuid as u32,
    ];
    quarters
        .iter()
        .fold(0i32, |acc, quarter| acc ^ quarter.cast_signed())
}

/// Adds an item entity at `pos` with `motion` (the item spawn of `dropHorn`).
fn spawn_horn_item(
    world: &mut dyn crate::world::BlockWorld,
    pos: Vec3,
    stack: ItemStack,
    motion: Vec3,
) {
    if stack.is_empty() {
        return;
    }
    let spawn = crate::entity::item::SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion: [motion.x, motion.y, motion.z],
        pickup_delay: crate::entity::item::DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    crate::entity::item::spawn(world, stack, &spawn);
}

/// The goat fields of the mob in `cx`.
pub fn goat_data(cx: &MobCtx<'_>) -> Option<GoatData> {
    match &cx.mob().species {
        Species::Goat(data) => Some(data.clone()),
        _ => None,
    }
}

/// The goat fields of `mob`.
pub fn goat_of_mob(mob: &Mob) -> GoatData {
    match &mob.species {
        Species::Goat(data) => data.clone(),
        _ => GoatData::default(),
    }
}

/// The goat fields of the mob in `cx`, mutable.
fn goat_of_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut GoatData> {
    match &mut cx.mob_mut().species {
        Species::Goat(data) => Some(data),
        _ => None,
    }
}

/// Stores the goat fields of the mob in `cx` and writes its synched values.
pub fn set_goat_data(cx: &mut MobCtx<'_>, goat: &GoatData) {
    let type_id = cx.type_id();
    match &mut cx.mob_mut().species {
        Species::Goat(data) => *data = goat.clone(),
        _ => return,
    }
    sync_data(type_id, goat, &mut cx.base_mut().data);
}

#[cfg(test)]
#[path = "goat/tests.rs"]
mod tests;
