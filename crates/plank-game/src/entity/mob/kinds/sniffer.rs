//! `minecraft:sniffer` (M11d SN): the species data, the synched state and the kind hooks.
//!
//! **Record** ([`SnifferData`]): the [`SnifferState`] (`DATA_STATE`) and the seed drop
//! tick (`DATA_DROP_SEED_AT_TICK`). Neither is saved: the sniffer's `readAdditionalSaveData`
//! adds nothing, so [`KEYS`] is empty and [`SnifferData::load`] / [`SnifferData::save`] are
//! no-ops. The explored positions and the other sniffing memories live in the brain.
//!
//! **Brain** (`ai`): `SnifferAi`'s sensors, activities and behaviors; the state
//! transitions, digging and the seed loot are here, the behaviors in
//! `entity::ai::brain::behaviors::sniffer`.
//!
//! **Breeding**: a sniffer has no child: both parents are finalized (age 6000, no love,
//! hearts, experience orb) and the mother drops a sniffer egg item with the egg-plop
//! sound (`on_bred`).
//!
//! **Food**: `#minecraft:sniffer_food`; the sniffer's own eating sound.
use plank_items::ItemId;
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::breeding;
use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::memory::{Memories, MemoryValue};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// `Sniffer.SNIFFER_BABY_START_AGE`: a hatched snifflet's age.
pub const BABY_START_AGE: i32 = -48_000;
/// `Sniffer.DIGGING_DROP_SEED_OFFSET_TICKS`: the seed drops 120 ticks after digging starts.
pub const DIGGING_DROP_SEED_OFFSET: i32 = 120;
/// `Sniffer.DIGGING_BB_HEIGHT_OFFSET`: the digging box is 0.4 shorter.
pub const DIGGING_HEIGHT_OFFSET: f32 = 0.4;
/// `Sniffer.DIGGING_DIMENSIONS`' eye height.
pub const DIGGING_EYE_HEIGHT: f32 = 0.81;
/// `Sniffer.MAX_LOOK_DISTANCE`.
pub const MAX_LOOK_DISTANCE: i32 = 6;
/// `SnifferAI.SNIFFING_COOLDOWN_TICKS`: the sniff cooldown after a dig.
pub const SNIFFING_COOLDOWN: i64 = 9600;
/// The seed drop gift loot table.
pub const DIGGING_LOOT: &str = "minecraft:gameplay/sniffer_digging";
/// The baby age scale (`AgeableMob.getAgeScale`).
const BABY_SCALE: f32 = 0.5;

/// `Sniffer.State`: the synched state, by id.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SnifferState {
    /// `IDLING` (0).
    #[default]
    Idling,
    /// `FEELING_HAPPY` (1).
    FeelingHappy,
    /// `SCENTING` (2).
    Scenting,
    /// `SNIFFING` (3).
    Sniffing,
    /// `SEARCHING` (4).
    Searching,
    /// `DIGGING` (5).
    Digging,
    /// `RISING` (6).
    Rising,
}

impl SnifferState {
    /// Every state, by id.
    pub const ALL: [Self; 7] = [
        Self::Idling,
        Self::FeelingHappy,
        Self::Scenting,
        Self::Sniffing,
        Self::Searching,
        Self::Digging,
        Self::Rising,
    ];

    /// The wire id (`Sniffer.State.id()`).
    pub const fn id(self) -> u32 {
        match self {
            Self::Idling => 0,
            Self::FeelingHappy => 1,
            Self::Scenting => 2,
            Self::Sniffing => 3,
            Self::Searching => 4,
            Self::Digging => 5,
            Self::Rising => 6,
        }
    }

    /// The state of wire id `id` (an unknown id reads as idling, `ByIdMap`'s out-of-bounds
    /// strategy).
    pub const fn from_id(id: u32) -> Self {
        match id {
            1 => Self::FeelingHappy,
            2 => Self::Scenting,
            3 => Self::Sniffing,
            4 => Self::Searching,
            5 => Self::Digging,
            6 => Self::Rising,
            _ => Self::Idling,
        }
    }
}

/// `Sniffer`'s fields: the state and the seed drop tick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnifferData {
    /// `DATA_STATE`.
    pub state: SnifferState,
    /// `DATA_DROP_SEED_AT_TICK`.
    pub drop_seed_at_tick: i32,
}

impl SnifferData {
    /// `readAdditionalSaveData`'s species part: nothing (the state is synched only).
    pub fn load(&mut self, nbt: &Compound) {
        let _ = nbt;
    }

    /// `addAdditionalSaveData`'s species part: nothing.
    pub fn save(&self, out: &mut Compound) {
        let _ = out;
    }
}

/// `Sniffer`'s hooks: SN overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        ai::register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        _pos: Vec3,
        _yaw: f32,
    ) {
        fin.ageable(group);
        fin.mob_part();
    }

    fn check_spawn_rules(
        &self,
        _world: &dyn BlockWorld,
        _type_id: i32,
        _reason: crate::hooks::SpawnReason,
        _pos: BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        // The sniffer registers no spawn-placement predicate in vanilla: `checkSpawnRules`
        // answers true without asking one (the oracle's `R` line: ok=true).
        true
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut AiCx<'_, '_>,
        brain: Option<&mut crate::entity::ai::brain::Brain>,
    ) {
        if let Some(brain) = brain {
            brain.tick(cx);
            ai::update_activity(brain);
        }
    }

    fn pre_tick(&self, cx: &mut MobCtx<'_>) -> bool {
        digging_entity_action(cx);
        drop_seed(cx);
        false
    }

    fn before_remove(&self, world: &mut dyn BlockWorld, id: i32) {
        // `Sniffer.die` transitions to idling first; the removal path is the closest hook.
        if let Some(entity) = world.context().entities.get_mut(id)
            && let EntityKind::Mob(mob) = &mut entity.kind
            && let Species::Sniffer(data) = &mut mob.species
        {
            data.state = SnifferState::Idling;
            let type_id = entity.base.type_id;
            sync_data(type_id, data, &mut entity.base.data);
        }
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
        // `Sniffer.getMaxHeadYRot` is 50.
        50.0
    }

    fn get_breed_offspring(&self, _cx: &mut MobCtx<'_>, _partner: i32) -> breeding::BreedOffspring {
        // `Sniffer.spawnChildFromBreeding` never calls `getBreedOffspring`: it lays an egg.
        breeding::BreedOffspring::None
    }

    fn on_bred(&self, cx: &mut MobCtx<'_>, _partner: i32, child: Option<i32>) {
        if child.is_none() {
            lay_egg(cx);
        }
    }

    fn can_mate(&self, cx: &MobCtx<'_>, partner: i32) -> bool {
        can_mate(cx, partner)
    }
}

/// `Sniffer.canMate`: both sniffers' states are one of `IDLING`, `SCENTING` and
/// `FEELING_HAPPY` (the shared love checks are in the breeding core).
pub fn can_mate(cx: &MobCtx<'_>, partner: i32) -> bool {
    const MATEABLE: [SnifferState; 3] = [
        SnifferState::Idling,
        SnifferState::Scenting,
        SnifferState::FeelingHappy,
    ];
    if !MATEABLE.contains(&state(cx.mob())) {
        return false;
    }
    let Some(entity) = cx.world.context_ref().entities.get(partner) else {
        return false;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    let Species::Sniffer(other) = &mob.species else {
        return false;
    };
    MATEABLE.contains(&other.state)
}

/// The NBT keys the kind's codec owns: none (the state is synched only).
pub const KEYS: &[&str] = &[];

/// Writes a sniffer's synched values into `data`: the state's wire id as a varint (the
/// idling default stays unset) and the seed drop tick (0 stays unset).
pub fn sync_data(type_id: i32, sniffer: &SnifferData, data: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_STATE") {
        if sniffer.state == SnifferState::Idling {
            data.reset(slot);
        } else {
            data.set(
                slot,
                DataValue::Encoded(super::cat::varint(sniffer.state.id())),
            );
        }
    }
    if let Some(slot) = index(type_id, "DATA_DROP_SEED_AT_TICK") {
        data.set_typed(type_id, slot, DataValue::Int(sniffer.drop_seed_at_tick));
    }
}

/// The sniffer's state (`getState`).
pub fn state(mob: &Mob) -> SnifferState {
    match &mob.species {
        Species::Sniffer(data) => data.state,
        _ => SnifferState::Idling,
    }
}

/// The seed drop tick (`DATA_DROP_SEED_AT_TICK`).
pub fn drop_seed_at_tick(mob: &Mob) -> i32 {
    match &mob.species {
        Species::Sniffer(data) => data.drop_seed_at_tick,
        _ => 0,
    }
}

/// Runs `f` on the stored sniffer `id`'s data and syncs the two values.
fn update(world: &mut dyn BlockWorld, id: i32, f: impl FnOnce(&mut SnifferData)) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let Species::Sniffer(data) = &mut mob.species else {
        return;
    };
    f(data);
    sync_data(type_id, data, &mut entity.base.data);
}

/// `Sniffer.transitionTo(state)`: the sounds and events of each transition, then the state.
/// The digging start records the seed drop tick and sends entity event 63.
pub fn transition(cx: &mut MobCtx<'_>, to: SnifferState) {
    match to {
        SnifferState::Idling | SnifferState::Searching => {}
        SnifferState::FeelingHappy => play(cx, "minecraft:entity.sniffer.happy", 1.0, 1.0),
        SnifferState::Scenting => {
            let pitch = if cx.mob().is_baby() { 1.3 } else { 1.0 };
            play(cx, "minecraft:entity.sniffer.scenting", 1.0, pitch);
        }
        SnifferState::Sniffing => play(cx, "minecraft:entity.sniffer.sniffing", 1.0, 1.0),
        SnifferState::Digging => {
            // `setState(DIGGING)` first, then `onDiggingStart`: the drop tick and event 63.
            update(cx.world, cx.id, |data| data.state = to);
            let drop = cx.base().tick_count + DIGGING_DROP_SEED_OFFSET;
            update(cx.world, cx.id, |data| data.drop_seed_at_tick = drop);
            cx.entity_event(63);
            return;
        }
        SnifferState::Rising => play(cx, "minecraft:entity.sniffer.digging_stop", 1.0, 1.0),
    }
    update(cx.world, cx.id, |data| data.state = to);
}

/// `SnifferAi.resetSniffing`: forgets the digging and sniffing target memories and idles.
pub fn reset_sniffing(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    memories.erase(crate::entity::ai::brain::memory::MemoryId::SnifferDigging);
    memories.erase(crate::entity::ai::brain::memory::MemoryId::SnifferSniffingTarget);
    transition(cx.mob, SnifferState::Idling);
}

/// Plays the mob sound `name` at the mob.
fn play(cx: &mut MobCtx<'_>, name: &str, volume: f32, pitch: f32) {
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, volume, pitch);
    }
}

/// `Sniffer.isTempted`: a tempting player memory.
pub fn is_tempted(memories: &Memories) -> bool {
    memories.has(crate::entity::ai::brain::memory::MemoryId::TemptingPlayer)
}

/// `Sniffer.isPanicking` through the brain memory.
pub fn is_panicking(memories: &Memories) -> bool {
    memories.has(crate::entity::ai::brain::memory::MemoryId::IsPanicking)
}

/// `Sniffer.canSniff`: not tempted, not panicking, not in water, not in love, on the
/// ground, no passenger and not leashed.
pub fn can_sniff(cx: &AiCx<'_, '_>, memories: &Memories) -> bool {
    let base = cx.mob.base();
    !is_tempted(memories)
        && !is_panicking(memories)
        && !base.physics.in_water
        && !breeding::is_in_love(cx.mob.mob())
        && base.on_ground
        && base.vehicle.is_none()
        && cx.mob.mob().mob.leash.is_none()
}

/// `getHeadPosition`: the position 2.25 blocks forward.
fn head_position(base: &crate::entity::EntityBase) -> Vec3 {
    let yaw = f64::from(base.yaw) * std::f64::consts::PI / 180.0;
    Vec3::new(
        base.pos.x - yaw.sin() * 2.25,
        base.pos.y,
        base.pos.z + yaw.cos() * 2.25,
    )
}

/// `getHeadBlock`: the head position at the mob's y plus 0.2, floored.
pub fn head_block(cx: &AiCx<'_, '_>) -> BlockPos {
    let base = cx.mob.base();
    let head = head_position(base);
    let pos = Vec3::new(head.x, base.pos.y + 0.2, head.z);
    crate::entity::ai::brain::behaviors::containing(pos)
}

/// `canDig(pos)`: the block is diggable, not explored yet in this dimension, and a path to
/// it reaches.
pub fn can_dig_at(cx: &mut AiCx<'_, '_>, memories: &Memories, pos: BlockPos) -> bool {
    let diggable = crate::blocks::families::state::in_static_tag(
        cx.mob.world.state(pos),
        "minecraft:sniffer_diggable_block",
    );
    if !diggable {
        return false;
    }
    let dimension = cx.mob.world.context_ref().environment.dimension;
    if explored_positions(memories)
        .iter()
        .any(|(explored_dimension, explored)| *explored_dimension == dimension && *explored == pos)
    {
        return false;
    }
    cx.nav
        .create_path_to_pos(cx.mob, pos, 1)
        .is_some_and(|path| path.reached)
}

/// `Sniffer.canDig()`: the general conditions and the block below the head.
pub fn can_dig(cx: &mut AiCx<'_, '_>, memories: &Memories) -> bool {
    let (in_water, on_ground, passenger, baby) = {
        let base = cx.mob.base();
        (
            base.physics.in_water,
            base.on_ground,
            base.vehicle.is_some(),
            cx.mob.mob().is_baby(),
        )
    };
    if is_panicking(memories) || is_tempted(memories) || baby || in_water || !on_ground || passenger
    {
        return false;
    }
    let head = head_block(cx);
    let below = BlockPos::new(head.x, head.y - 1, head.z);
    can_dig_at(cx, memories, below)
}

/// `calculateDigPosition`: up to five `LandRandomPos` searches (range 10, 12, ... 18), the
/// first position below which is diggable.
pub fn calculate_dig_position(cx: &mut AiCx<'_, '_>, memories: &Memories) -> Option<BlockPos> {
    for index in 0..5 {
        let Some(found) =
            crate::entity::ai::random_pos::land_pos(cx.mob, &*cx.nav, 10 + 2 * index, 3)
        else {
            continue;
        };
        let pos = crate::entity::ai::brain::behaviors::containing(found);
        if !crate::interaction::rules::within_world_border(&cx.mob.world.world_border(), pos) {
            continue;
        }
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        if can_dig_at(cx, memories, below) {
            return Some(below);
        }
    }
    None
}

/// The explored positions memory (`getExploredPositions`): dimension and block, newest
/// first.
pub fn explored_positions(memories: &Memories) -> &[(String, BlockPos)] {
    match memories.get(crate::entity::ai::brain::memory::MemoryId::SnifferExploredPositions) {
        Some(MemoryValue::GlobalPositions(positions)) => positions,
        _ => &[],
    }
}

/// `storeExploredPosition`: keeps the newest 20 and puts `position` first.
pub fn store_explored_position(cx: &mut AiCx<'_, '_>, memories: &mut Memories, position: BlockPos) {
    let dimension = cx.mob.world.context_ref().environment.dimension.to_owned();
    let mut updated: Vec<(String, BlockPos)> = explored_positions(memories)
        .iter()
        .take(20)
        .cloned()
        .collect();
    updated.insert(0, (dimension, position));
    memories.set(
        crate::entity::ai::brain::memory::MemoryId::SnifferExploredPositions,
        MemoryValue::GlobalPositions(updated),
    );
}

/// `Sniffer.onDiggingComplete(success)`: a successful dig marks the position below as
/// explored.
pub fn on_digging_complete(cx: &mut AiCx<'_, '_>, memories: &mut Memories, success: bool) {
    if !success {
        return;
    }
    let base = cx.mob.base();
    let on_pos = crate::entity::ai::brain::behaviors::containing(Vec3::new(
        base.pos.x,
        base.pos.y - 0.2,
        base.pos.z,
    ));
    store_explored_position(cx, memories, on_pos);
}

/// `Sniffer.tick`'s digging case: every ten ticks it posts `entity_action` at the head
/// block (`emitDiggingParticles`), which sculk sensors of frequency 4 can hear.
fn digging_entity_action(cx: &mut MobCtx<'_>) {
    if state(cx.mob()) != SnifferState::Digging || cx.base().tick_count % 10 != 0 {
        return;
    }
    let head = {
        let base = cx.base();
        let head = head_position(base);
        Vec3::new(head.x, base.pos.y + 0.2, head.z)
    };
    let pos = crate::entity::ai::brain::behaviors::containing(head);
    let id = cx.id;
    cx.world.post_game_event(
        crate::world::game_event::events::GameEvent::ENTITY_ACTION,
        crate::world::game_event::events::block_center(pos),
        &crate::world::game_event::events::GameEventContext::of(EntityRef::Stored(id)),
    );
}

/// The digging tick: at the recorded tick the gift loot table rolls and each stack drops
/// at the head block with the default pickup delay, then the seed sound.
pub fn drop_seed(cx: &mut MobCtx<'_>) {
    if state(cx.mob()) != SnifferState::Digging
        || drop_seed_at_tick(cx.mob()) != cx.base().tick_count
    {
        return;
    }
    let head = {
        let base = cx.base();
        let head = head_position(base);
        let pos = Vec3::new(head.x, base.pos.y + 0.2, head.z);
        crate::entity::ai::brain::behaviors::containing(pos)
    };
    let stacks = super::chicken::gift_stacks(cx, DIGGING_LOOT);
    for stack in stacks {
        let pos = Vec3::new(f64::from(head.x), f64::from(head.y), f64::from(head.z));
        super::chicken::spawn_at(cx, stack, pos);
    }
    play(cx, "minecraft:entity.sniffer.drop_seed", 1.0, 1.0);
}

/// `Sniffer.spawnChildFromBreeding`'s tail: the egg-plop sound with a drawn pitch, then a
/// sniffer egg item entity at the mob.
fn lay_egg(cx: &mut MobCtx<'_>) {
    let e = cx.e();
    let pitch = (e.next_float() - e.next_float()) * 0.2 + 0.5;
    if let Some(sound) = sound_id("minecraft:block.sniffer_egg.plop") {
        cx.sound(sound, 1.0, pitch);
    }
    if let Some(egg) = ItemId::from_name("minecraft:sniffer_egg") {
        let stack = plank_items::ItemStack::new(egg, 1, plank_items::ComponentPatch::EMPTY);
        let pos = cx.base().pos;
        super::chicken::spawn_at(cx, stack, pos);
    }
}

/// The mob's sound events: the sniffer's ambient (none while digging or searching), hurt,
/// death and step.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let quiet = matches!(state(mob), SnifferState::Digging | SnifferState::Searching);
    let ambient = if quiet {
        None
    } else {
        sound_id("minecraft:entity.sniffer.idle")
    };
    MobSoundSet {
        ambient,
        hurt: sound_id("minecraft:entity.sniffer.hurt"),
        death: sound_id("minecraft:entity.sniffer.death"),
        step: sound_id("minecraft:entity.sniffer.step"),
    }
}

/// `isFood`: `#minecraft:sniffer_food`.
pub fn is_food(item: ItemId) -> bool {
    plank_data::tags::static_tag("minecraft:item", "minecraft:sniffer_food")
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `Sniffer.playEatingSound`: the sniffer eat sound at volume 1 with a pitch drawn from
/// the level random between 0.8 and 1.2.
pub fn play_eating_sound(cx: &mut MobCtx<'_>) {
    let pitch = 0.8 + cx.l().next_float() * 0.4;
    if let Some(sound) = sound_id("minecraft:entity.sniffer.eat") {
        cx.sound(sound, 1.0, pitch);
    }
}

/// Sets a fresh sniffer's age to the snifflet start (a hatched egg).
pub fn set_baby(entity: &mut Entity) {
    breeding::set_age_of(entity, BABY_START_AGE);
}

/// `getDefaultDimensions`' species part: a digging sniffer's shorter box, scaled by the age
/// scale.
pub fn dimensions(
    state: SnifferState,
    baby: bool,
    (width, height, eye): (f32, f32, f32),
) -> (f32, f32, f32) {
    if state != SnifferState::Digging {
        // `LivingEntity.getDefaultDimensions`: the type's box scaled by the age scale.
        let scale = if baby { BABY_SCALE } else { 1.0 };
        return (width * scale, height * scale, eye * scale);
    }
    let scale = if baby { BABY_SCALE } else { 1.0 };
    (
        width * scale,
        (height - DIGGING_HEIGHT_OFFSET) * scale,
        DIGGING_EYE_HEIGHT * scale,
    )
}

#[cfg(test)]
#[path = "sniffer/tests.rs"]
mod tests;

#[path = "sniffer/ai.rs"]
mod ai;
