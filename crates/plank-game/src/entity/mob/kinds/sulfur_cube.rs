//! `minecraft:sulfur_cube` (M11c1 CU): an `AbstractCubeMob` of size 1 (a baby) or 2 that can
//! swallow one item into its body slot. It shares the slime's hopping, squish and split code
//! ([`super::slime`]); this file is what it adds.
//!
//! **Archetypes** (`archetype`): the swallowed item selects archetypes through the
//! `#minecraft:sulfur_cube_archetype/<name>` item tags. A change of the body slot is noticed
//! at the start of the tick ([`refresh_body`], vanilla's `collectEquipmentChanges`): the old
//! archetypes' attribute modifiers come off, the cube forgets its buoyancy, explosion, contact
//! damages, knockback and sound settings and takes the new archetypes' (the last archetype's
//! knockback and sounds win). With a body item all its goals are removed and it stands still
//! (its move control does nothing); emptying the slot registers the goals again. It cannot
//! step up (see [`has_body`]), makes no step sound and its `CanPickUpLoot` saves as "no body
//! item".
//!
//! **Goals** (without a body item): the cube goals (float 1, random direction 4, keep on
//! jumping 5), a tempt goal 2 (speed 1, stop distance 1; adults follow a player holding
//! something swallowable, babies one holding `#sulfur_cube_food`) and the search for items 3
//! (the nearest item entity within 8 blocks that is swallowable and may be picked up, while it
//! is an adult with no pickup timer). It has no target goals and never deals touch damage.
//!
//! **Swallowing**: an adult without a body item takes one item of a swallowable item entity
//! within the pickup range (a mob's `aiStep` scan; the pickup timer must be over) or from a
//! player's hand (`mobInteract`; a held item of another kind than the swallowed one swaps it
//! and drops the old one). The slot drops when the cube dies. Shears take the item out again
//! (the timer becomes 100 so it does not swallow it back at once).
//!
//! **Fuse**: an archetype with explosion data lets the cube be primed by fire (flint and
//! steel, a fire charge, fire damage, a burning arrow), by an explosion (an imminent, shorter
//! fuse) or by standing in a powered block; priming needs `tnt_explodes`. A primed cube is
//! permanently invulnerable, counts the fuse down and at 0 explodes (`getDefaultDamageSource`,
//! the TNT interaction when `mob_griefing` is on, else none) and leaves the level.
//!
//! **Push and contact**: while it holds an item a player touching it within 1.3 blocks pushes
//! it by the player's speed (scaled 0.3, 0.16 riding, at most 0.5), and its archetype's
//! contact damage hurts what it pushes. A hit with an attacker knocks it back by the
//! archetype's power rotated by the angle of the hit ([`knockback_motion`]).
//!
//! **Bucket**: an empty bucket picks the cube up (the bucket holds its data and its body item
//! as `sulfur_cube_content`); emptying the bucket spawns it back ([`spawn_from_bucket`]).
//!
//! Known differences: the attacker's look angle is approximated by the direction to the cube
//! (players' pitch and yaw are not in the world facts), which leaves the horizontal turn at 0;
//! the player's speed in a push is the server-side motion; Paper's `EntityIgniteEvent` and
//! `EntityCollideWithEntityEvent` are not raised; a swallowed item loses its components when
//! it comes from a hand (the item entity path keeps them); `canBreatheUnderwater`, the
//! omnidirectional air mover, freeze immunity and leashing of a cube with a body item are not
//! modelled; the head yaw of a cube with a body item is not locked at the look control.

mod archetype;
#[cfg(test)]
mod cu_tests;

use super::cow::DispenserShear;
use std::sync::Arc;

use plank_items::components::equippable::EquipmentSlot;
use plank_items::components::nbt::CustomData;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack, ItemStackTemplate};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use self::archetype::{ContactDamage, ExplosionData, SoundSettings};
use super::super::push;
use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::{SlimeData, Species};
use super::super::state::AiNote;
use super::super::{Mob, MobCtx};
use super::cow::{hand_item, player_ref};
use super::slime;
use crate::attribute::definitions::names;
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::riding;
use crate::entity::{Entity, EntityKind, RemovalReason};
use crate::hooks::{BucketEntity, Decision, ExplosionPrime, ItemRef, ShearEntity, SpawnReason};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::explosion::{
    self, BlockInteraction, ExplosionDamage, ExplosionParams, ExplosionVisuals,
};
use crate::world::game_event::GameEvent;

/// `PICKUP_TIMER_DURATION`.
pub const PICKUP_TIMER_DURATION: i32 = 100;
/// `PUSH_DISTANCE_THRESHOLD`: the horizontal distance of a push, as a float widened.
const PUSH_DISTANCE: f64 = 1.3_f32 as f64;
/// `MAX_PLAYER_PUSH_SPEED`.
const MAX_PLAYER_PUSH_SPEED: f64 = 0.5;
/// The tags the cube reads.
const SWALLOWABLE: &str = "minecraft:sulfur_cube_swallowable";
/// `#minecraft:sulfur_cube_food`.
const FOOD: &str = "minecraft:sulfur_cube_food";
/// `Items.BUCKET`.
const BUCKET: &str = "minecraft:bucket";
/// A baby's age (`getBabyStartAge`).
const BABY_AGE: i32 = -24_000;

/// `SulfurCube`'s fields.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent cube flags"
)]
pub struct SulfurCubeData {
    /// The `AbstractCubeMob` fields.
    pub cube: SlimeData,
    /// `pickupTimer`.
    pub pickup_timer: i32,
    /// `pushSoundCooldown`.
    pub push_sound_cooldown: i32,
    /// `FROM_BUCKET`.
    pub from_bucket: bool,
    /// `fuse` (-1: not primed).
    pub fuse: i32,
    /// `MAX_FUSE` (the synched fuse set when it was primed or loaded).
    pub max_fuse: i32,
    /// Whether the body slot holds an item (a mirror of the equipment, for the checks that only
    /// see the species).
    pub has_body: bool,
    /// The body stack the derived state below was computed for (`lastEquipmentItems[BODY]`).
    pub applied_body: ItemStack,
    /// `floatsInLiquids`.
    pub floats: bool,
    /// `explosionData`.
    pub explosion: Option<ExplosionData>,
    /// `contactDamages`.
    pub contacts: Vec<ContactDamage>,
    /// `knockbackModifier` (horizontal, vertical).
    pub knockback: (f32, f32),
    /// `soundSettings`.
    pub sound: SoundSettings,
    /// Whether the cold archetype's location effect is active
    /// (`activeLocationDependentEffects`; not saved).
    pub cold_disk_active: bool,
    /// The last position of each player that touched the cube (their speed; not saved).
    pub pushers: Vec<(i32, Vec3)>,
}

impl Default for SulfurCubeData {
    fn default() -> Self {
        Self {
            cube: SlimeData::default(),
            pickup_timer: 0,
            push_sound_cooldown: 0,
            from_bucket: false,
            fuse: -1,
            max_fuse: -1,
            has_body: false,
            applied_body: ItemStack::EMPTY,
            floats: false,
            explosion: None,
            contacts: Vec::new(),
            knockback: archetype::DEFAULT_KNOCKBACK,
            sound: archetype::default_sound(),
            cold_disk_active: false,
            pushers: Vec::new(),
        }
    }
}

impl SulfurCubeData {
    /// `readAdditionalSaveData`'s species part: the cube's keys, `pickup_timer`,
    /// `from_bucket` and `fuse` (which is also the synched maximum). The body item is read with
    /// the equipment; its archetypes are applied at the first tick.
    pub fn load(&mut self, nbt: &Compound) {
        self.cube.load(nbt);
        self.pickup_timer = nbt.int("pickup_timer").unwrap_or(0);
        self.from_bucket = nbt.boolean("from_bucket").unwrap_or(false);
        self.fuse = nbt.int("fuse").unwrap_or(-1);
        self.max_fuse = self.fuse;
        self.has_body = nbt
            .compound("equipment")
            .is_some_and(|map| map.compound("body").is_some());
    }

    /// `addAdditionalSaveData`'s species part. `CanPickUpLoot` is "no body item" (the override
    /// of `canPickUpLoot`).
    pub fn save(&self, out: &mut Compound) {
        self.cube.save(out);
        out.insert("pickup_timer", self.pickup_timer);
        out.insert("from_bucket", self.from_bucket);
        out.insert("fuse", self.fuse);
        out.insert("CanPickUpLoot", !self.has_body);
    }

    /// `isPrimed`.
    pub const fn is_primed(&self) -> bool {
        self.fuse >= 0
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["pickup_timer", "from_bucket", "fuse"];

/// Whether the sulfur cube `mob` holds a body item (`false` for any other mob).
pub fn has_body(mob: &Mob) -> bool {
    data(mob).is_some_and(|sulfur| sulfur.has_body)
}

fn data(mob: &Mob) -> Option<&SulfurCubeData> {
    match &mob.species {
        Species::SulfurCube(data) => Some(data),
        _ => None,
    }
}

fn data_mut(mob: &mut Mob) -> Option<&mut SulfurCubeData> {
    match &mut mob.species {
        Species::SulfurCube(data) => Some(data),
        _ => None,
    }
}

/// Whether `item` is in the item tag `tag`.
fn item_tagged(item: ItemId, tag: &str) -> bool {
    !item.is_air()
        && plank_data::tags::registry_tag("minecraft:item", tag)
            .is_some_and(|t| t.contains(u32::from(item.raw())))
}

/// `isSwallowableItem`.
pub fn is_swallowable(item: ItemId) -> bool {
    item_tagged(item, SWALLOWABLE)
}

// =============================================================================================
// Age and size
// =============================================================================================

/// `setBaby(true)` on the record (the age only; the caller refreshes the box and the synched
/// baby flag when it holds the entity).
pub fn become_baby(mob: &mut Mob) {
    if let Some(ageable) = mob.mob.ageable.as_mut()
        && ageable.age >= 0
    {
        ageable.age = BABY_AGE;
    }
}

/// `SulfurCube.setUpSplitCube`'s `setBaby(true)` on a split child.
pub fn set_baby_entity(child: &mut Entity) {
    if let EntityKind::Mob(mob) = &mut child.kind {
        become_baby(mob);
    }
    super::super::spawn::sync_data(child);
}

/// `ageBoundaryReached`: a cube that comes of age grows to size 2 at full health. Whether it
/// did (the entity's synched data are then refreshed already).
pub fn age_boundary_reached(entity: &mut Entity, age: i32) -> bool {
    let is_cube = matches!(&entity.kind, EntityKind::Mob(mob) if data(mob).is_some());
    if !is_cube || age < 0 {
        return false;
    }
    slime::set_size_entity(entity, 2, true);
    true
}

// =============================================================================================
// Goals
// =============================================================================================

/// `registerGoals`: the cube goals, then the tempt goal 2 and the item search 3 (no targets).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    slime::register_base_goals(ai);
    ai.goals.add(
        2,
        GoalKind::Cube(slime::CubeGoal::Tempt(TemptState::default())),
    );
    ai.goals.add(
        3,
        GoalKind::Cube(slime::CubeGoal::SearchItems { target: None }),
    );
}

/// The constructor's species draws from `E` after the goals (none).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `removeAllGoals(g -> true)` then, without a body item, `registerGoals()`; with one, the
/// cube also stops (`setSpeed(0)`). The goals' side of `collectEquipmentChanges`.
fn apply_goals(ai: &mut MobAi, cx: &mut MobCtx<'_>) {
    let has_body = cx
        .entity()
        .and_then(|entity| match &entity.kind {
            EntityKind::Mob(mob) => data(mob).map(|data| data.has_body),
            _ => None,
        })
        .unwrap_or(false);
    {
        let (goals, _, _, mut parts) = ai.split();
        let mut acx = parts.cx(cx);
        goals.remove_where(&mut acx, |_| true);
    }
    if has_body {
        cx.mob_mut().mob.body.speed = 0.0;
    } else {
        let type_id = cx.type_id();
        register_goals(ai, type_id);
    }
}

/// `onEquipItem`'s species part: the body slot's goals (now when the AI is here, else through
/// the AI's inbox).
pub fn on_equip(ai: Option<&mut MobAi>, cx: &mut MobCtx<'_>, slot: EquipmentSlot) {
    if slot != EquipmentSlot::Body {
        return;
    }
    match ai {
        Some(ai) => apply_goals(ai, cx),
        None => {
            if cx.world.context_ref().mob_tick.detached == Some(cx.id) {
                cx.mob_mut()
                    .mob
                    .ai_inbox
                    .push(AiNote::Equipped(EquipmentSlot::Body));
            }
        }
    }
}

/// Rebuilds the goals of the cube in `cx` after its body slot changed.
fn rebuild_goals(cx: &mut MobCtx<'_>) {
    match cx.mob_mut().ai.take() {
        Some(mut ai) => {
            apply_goals(&mut ai, cx);
            if cx.entity().is_some() {
                cx.mob_mut().ai = Some(ai);
            }
        }
        None => on_equip(None, cx, EquipmentSlot::Body),
    }
}

/// `SulfurCubeTemptGoal`'s state (`TemptGoal.ForNonPathfinders`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TemptState {
    /// `player`.
    pub player: Option<EntityRef>,
    /// `calmDown`.
    pub calm_down: i32,
}

/// The tempt goal's item test: `#sulfur_cube_food` for a baby, else the swallowable items.
fn tempting(baby: bool, item: ItemId) -> bool {
    if baby {
        item_tagged(item, FOOD)
    } else {
        is_swallowable(item)
    }
}

/// `TemptGoal.canUse`: the calm-down counts down first; else the nearest player within the
/// tempt range (non-combat, no line of sight) holding a tempting item, which Paper's
/// `entity.target` hook (`TEMPT`) may veto or replace.
pub fn tempt_can_use(state: &mut TemptState, cx: &mut AiCx<'_, '_>) -> bool {
    if state.calm_down > 0 {
        state.calm_down -= 1;
        return false;
    }
    let baby = cx.mob.mob().is_baby();
    let range = cx.mob.attribute("minecraft:tempt_range");
    let conditions = TargetingConditions::non_combat()
        .ignore_line_of_sight()
        .range(range);
    let candidates: Vec<LivingFacts> = cx
        .mob
        .world
        .players()
        .iter()
        .map(super::super::player_facts)
        .filter(|facts| facts.hands.iter().any(|item| tempting(baby, *item)))
        .collect();
    let from = cx.mob.base().pos;
    state.player = crate::entity::ai::goal::target::nearest(cx, &candidates, &conditions, from)
        .map(|facts| facts.entity);
    if let Some(player) = state.player {
        let entity = cx.mob.id;
        let hooks = cx.mob.hooks();
        let scope = cx.mob.world.context_ref().hook_scope();
        let decision = hooks.ask(|hooks| {
            hooks.entity_target(
                scope,
                &crate::hooks::EntityTarget {
                    entity,
                    target: Some(player),
                    reason: crate::hooks::TargetReason::Tempt,
                },
            )
        });
        match decision {
            Decision::Allow => {}
            Decision::Cancel => return false,
            Decision::Modify(other) => state.player = other,
        }
    }
    state.player.is_some()
}

/// `canContinueToUse` (no scaring): `canUse` again.
pub fn tempt_can_continue(state: &mut TemptState, cx: &mut AiCx<'_, '_>) -> bool {
    tempt_can_use(state, cx)
}

/// `start`: nothing to remember (it cannot be scared).
pub fn tempt_start(state: &mut TemptState, cx: &mut AiCx<'_, '_>) {
    let _ = (state, cx);
}

/// `stop`: forgets the player, stops (`setWantedMovement(0)`), calms down for
/// `reducedTickDelay(100)`.
pub fn tempt_stop(state: &mut TemptState, cx: &mut AiCx<'_, '_>) {
    state.player = None;
    slime::cube_set_wanted_movement(cx.moves, 0.0);
    state.calm_down = crate::entity::ai::goal::reduced_tick_delay(100);
}

/// `tick`: looks at the player; within the stop distance (1 block) it stops, else it turns
/// toward the player and hops at it.
pub fn tempt_tick(state: &mut TemptState, cx: &mut AiCx<'_, '_>) {
    let Some(player) = state.player else {
        return;
    };
    let max_head_yaw = super::max_head_yaw(cx.mob.mob());
    cx.look
        .set_look_at_entity(cx.mob, player, max_head_yaw + 20.0, 40.0);
    let close = cx.mob.living(player).is_some_and(|facts| {
        let own = cx.mob.base().pos;
        let (dx, dy, dz) = (
            facts.pos.x - own.x,
            facts.pos.y - own.y,
            facts.pos.z - own.z,
        );
        dx * dx + dy * dy + dz * dz < 1.0
    });
    if close {
        slime::cube_set_wanted_movement(cx.moves, 0.0);
    } else {
        crate::entity::ai::goal::combat::mob_look_at(cx.mob, player, 10.0, 10.0);
        let yaw = cx.mob.base().yaw;
        slime::cube_set_direction(cx.mob, yaw, true);
    }
}

/// `SulfurCubeSearchForItemsGoal.canUse`: an adult with no pickup timer takes the nearest
/// allowed item entity within 8 blocks (first of the query order on a tie) as its target.
pub fn search_can_use(target: &mut Option<EntityRef>, cx: &mut AiCx<'_, '_>) -> bool {
    let mob = cx.mob.mob();
    let Some(sulfur) = data(mob) else {
        return false;
    };
    if mob.is_baby() || sulfur.pickup_timer > 0 {
        return false;
    }
    let own = cx.mob.base().bounding_box();
    let area = [
        own[0] - 8.0,
        own[1] - 8.0,
        own[2] - 8.0,
        own[3] + 8.0,
        own[4] + 8.0,
        own[5] + 8.0,
    ];
    let pos = cx.mob.base().pos;
    let entities = &cx.mob.world.context_ref().entities;
    let mut best: Option<(f64, i32)> = None;
    for entry in entities.query(&area, |_| true) {
        let crate::entity::index::IndexEntry::Entity(id) = entry else {
            continue;
        };
        let Some(entity) = entities.get(id) else {
            continue;
        };
        let EntityKind::Item(item) = &entity.kind else {
            continue;
        };
        if item.pickup_delay > 0 || !entity.base.is_alive() || !is_swallowable(item.stack().item())
        {
            continue;
        }
        let (dx, dy, dz) = (
            entity.base.pos.x - pos.x,
            entity.base.pos.y - pos.y,
            entity.base.pos.z - pos.z,
        );
        let distance = dx * dx + dy * dy + dz * dz;
        if best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, id));
        }
    }
    *target = best.map(|(_, id)| EntityRef::Stored(id));
    target.is_some()
}

/// `tick`: looks at the item and hops at it.
pub fn search_tick(target: Option<EntityRef>, cx: &mut AiCx<'_, '_>) {
    let Some(EntityRef::Stored(id)) = target else {
        return;
    };
    let Some(item) = cx.mob.world.context_ref().entities.get(id) else {
        return;
    };
    let point = (
        item.base.pos,
        item.base.pos.y + f64::from(crate::entity::mob::eye_height_of(item)),
    );
    look_at_point(cx.mob, point.0, point.1, 10.0, 10.0);
    let yaw = cx.mob.base().yaw;
    slime::cube_set_direction(cx.mob, yaw, true);
}

/// `Mob.lookAt` toward a point: the body yaw and pitch turned by at most the given steps.
fn look_at_point(cx: &mut MobCtx<'_>, at: Vec3, eye_y: f64, y_max: f32, x_max: f32) {
    let pos = cx.base().pos;
    let eye = cx.eye_pos().y;
    let (dx, dz) = (at.x - pos.x, at.z - pos.z);
    let dy = eye_y - eye;
    let horizontal = (dx * dx + dz * dz).sqrt();
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) casts")]
    let (yaw, pitch) = (
        (crate::util::mth::atan2(dz, dx) * 180.0 / f64::from(std::f32::consts::PI)) as f32 - 90.0,
        (-(crate::util::mth::atan2(dy, horizontal) * 180.0 / f64::from(std::f32::consts::PI)))
            as f32,
    );
    let base = cx.base_mut();
    base.pitch = rotate_towards(base.pitch, pitch, x_max);
    base.yaw = rotate_towards(base.yaw, yaw, y_max);
}

/// `Mob.rotateTowards`.
fn rotate_towards(current: f32, target: f32, max: f32) -> f32 {
    let delta = crate::entity::ai::control::wrap_degrees(target - current).clamp(-max, max);
    current + delta
}

// =============================================================================================
// Spawn, synched values
// =============================================================================================

/// `finalizeSpawn`: `AgeableMob`'s group roll (a baby from the second of a group, 5 percent),
/// `Mob`'s part, then the size: 1 for a baby, else 2.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    fin.generic(group);
    // The attribute instances in the order Paper saves them (see `Finalize::slime`).
    fin.mob.living.attributes.touch("minecraft:movement_speed");
    let size = if fin.mob.is_baby() { 1 } else { 2 };
    slime::set_size(fin.mob, size, true);
}

/// The synched values the record decides: the size, `FROM_BUCKET` and `MAX_FUSE`.
pub fn sync_data(type_id: i32, data: &SulfurCubeData, synched: &mut SynchedData) {
    slime::sync_data(type_id, &data.cube, synched);
    if let Some(slot) = index(type_id, "FROM_BUCKET") {
        if data.from_bucket {
            synched.set(slot, DataValue::Boolean(true));
        } else {
            synched.reset(slot);
        }
    }
    if let Some(slot) = index(type_id, "MAX_FUSE") {
        if data.max_fuse == -1 {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Int(data.max_fuse));
        }
    }
}

/// `checkSulfurCubeSpawnRules`: always (the biome's spawner and the placement decide).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = (world, type_id, reason, pos, l);
    true
}

// =============================================================================================
// The body slot
// =============================================================================================

/// The cold archetype's location effect (`SulfurCubeArchetypes.COLD`'s `ReplaceDisk`):
/// radius 3, height 1, offset `(0, -1, 0)`, water sources with air above and no collision,
/// placing frosted ice with a `block_place` game event per block; `None` when the tables
/// cannot name a piece of it.
fn cold_disk() -> Option<crate::enchant::effects::ReplaceDisk> {
    use crate::enchant::effects::{BlockTest, ReplaceDisk};
    use crate::enchant::value::LevelBasedValue;
    use crate::loot::table::{IdSet, PropertyMatcher};

    let water_state = plank_data::blocks::default_state("minecraft:water")?;
    let water_block = u32::try_from(plank_data::blocks::block_index(water_state)?).ok()?;
    let water_fluid = plank_items::registry::id_of("minecraft:fluid", "minecraft:water")?;
    Some(ReplaceDisk {
        radius: LevelBasedValue::Constant(3.0),
        height: LevelBasedValue::Constant(1.0),
        offset: [0, -1, 0],
        predicate: Some(BlockTest::AllOf(vec![
            BlockTest::MatchingBlockTag {
                offset: [0, 1, 0],
                tag: IdSet::Tag(plank_data::tags::static_tag(
                    "minecraft:block",
                    "minecraft:air",
                )?),
            },
            BlockTest::MatchingBlocks {
                offset: [0, 0, 0],
                blocks: IdSet::Ids(vec![water_block]),
            },
            BlockTest::MatchingFluids {
                offset: [0, 0, 0],
                fluids: IdSet::Ids(vec![water_fluid]),
                state: [(
                    String::from("source"),
                    PropertyMatcher::Exact(String::from("true")),
                )]
                .into_iter()
                .collect(),
            },
            BlockTest::Unobstructed { offset: [0, 0, 0] },
        ])),
        state: plank_data::blocks::default_state("minecraft:frosted_ice")?,
        game_event: Some(String::from("minecraft:block_place")),
    })
}

/// `SulfurCube.onChangedBlock`'s archetype location effects and their activation on an
/// archetype change (26.4): the cold disk runs when the cube is on the ground, rides
/// nothing and `mob_griefing` is on; deactivation does nothing (`ReplaceDisk` has no
/// deactivation hook). Called on the block change and when the body item changes.
pub fn cold_disk_on_changed_block(world: &mut dyn BlockWorld, id: i32) {
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 {
        return;
    }
    let met = {
        let Some(entity) = world.context_ref().entities.get(id) else {
            return;
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return;
        };
        let Some(sulfur) = data(mob) else {
            return;
        };
        let _ = sulfur;
        let body = mob.mob.equipment.get(EquipmentSlot::Body);
        archetype::matching(body.item())
            .iter()
            .any(|a| a.name == "cold")
            && entity.base.on_ground
            && entity.base.vehicle.is_none()
            && world.context_ref().rules.mob_griefing
    };
    let pos = {
        let Some(entity) = world.context().entities.get_mut(id) else {
            return;
        };
        let EntityKind::Mob(mob) = &mut entity.kind else {
            return;
        };
        let Some(sulfur) = data_mut(mob) else {
            return;
        };
        sulfur.cold_disk_active = met;
        entity.base.pos
    };
    if !met {
        return;
    }
    if let Some(disk) = cold_disk() {
        crate::enchant::location::replace_disk(world, EntityRef::Stored(id), &disk, 1, pos);
    }
}

/// `collectEquipmentChanges` for the body slot of the cube in `cx`: when the slot differs from
/// the stack the archetype state was computed for, the old archetypes' modifiers come off and
/// the new ones' go on, and the goals are rebuilt. Whether it changed.
pub fn refresh_body(cx: &mut MobCtx<'_>) -> bool {
    let current = cx.mob().mob.equipment.get(EquipmentSlot::Body).clone();
    let Some(sulfur) = data(cx.mob()) else {
        return false;
    };
    if sulfur.applied_body == current {
        return false;
    }
    let previous = sulfur.applied_body.clone();
    let mob = cx.mob_mut();
    for archetype in archetype::matching(previous.item()) {
        mob.living
            .attributes
            .remove_modifiers(&archetype.modifiers());
    }
    let mut floats = false;
    let mut explosion = None;
    let mut contacts = Vec::new();
    let mut knockback = archetype::DEFAULT_KNOCKBACK;
    let mut sound = archetype::default_sound();
    for archetype in archetype::matching(current.item()) {
        floats |= archetype.buoyant;
        if archetype.explosion.is_some() {
            explosion = archetype.explosion;
        }
        if let Some(contact) = archetype.contact {
            contacts.push(contact);
        }
        knockback = archetype.knockback;
        sound = archetype.sound;
        mob.living
            .attributes
            .add_transient_modifiers(&archetype.modifiers());
    }
    if let Some(sulfur) = data_mut(mob) {
        sulfur.has_body = !current.is_empty();
        sulfur.applied_body = current;
        sulfur.floats = floats;
        sulfur.explosion = explosion;
        sulfur.contacts = contacts;
        sulfur.knockback = knockback;
        sulfur.sound = sound;
    }
    rebuild_goals(cx);
    // The archetype change activates (or deactivates) its location effects at once.
    cold_disk_on_changed_block(cx.world, cx.id);
    true
}

/// `setItemSlotAndDropWhenKilled(BODY, stack)`: the body slot, an always-dropped slot, then the
/// archetype state at once.
fn set_body_item(cx: &mut MobCtx<'_>, stack: ItemStack) {
    super::super::pickup::replace_item_slot(cx, EquipmentSlot::Body, stack);
    cx.mob_mut().mob.drop_chances.set(EquipmentSlot::Body, 2.0);
    refresh_body(cx);
}

/// `setItemSlot(BODY, EMPTY)`.
fn clear_body_item(cx: &mut MobCtx<'_>) {
    super::super::pickup::replace_item_slot(cx, EquipmentSlot::Body, ItemStack::EMPTY);
    refresh_body(cx);
}

/// `SulfurCube.pickUpItem` for the item entity `item_entity` holding `stack`: an adult without
/// a body item and past its pickup timer swallows one item (the absorb sound). The caller
/// takes the item (the animation, the shrink by one).
pub fn pick_up_item(cx: &mut MobCtx<'_>, item_entity: i32, stack: &ItemStack) -> bool {
    let _ = item_entity;
    let Some(sulfur) = data(cx.mob()) else {
        return false;
    };
    let can_hold = !sulfur.has_body && is_swallowable(stack.item()) && !cx.mob().is_baby();
    if !can_hold || sulfur.pickup_timer > 0 {
        return false;
    }
    set_body_item(cx, stack.copy_with_count(1));
    if let Some(sound) = sound_id("minecraft:entity.sulfur_cube.absorb") {
        let pitch = super::super::sounds::voice_pitch(cx);
        cx.sound(sound, 0.4 * size_of(cx), pitch);
    }
    true
}

/// The cube's size as a float.
#[allow(clippy::cast_precision_loss, reason = "a size of at most 127")]
fn size_of(cx: &MobCtx<'_>) -> f32 {
    data(cx.mob()).map_or(1.0, |sulfur| sulfur.cube.size as f32)
}

/// `makeSound(sound)`: the volume `0.4 × size` and the voice pitch (two entity random floats).
fn make_sound(cx: &mut MobCtx<'_>, name: &str) {
    let pitch = super::super::sounds::voice_pitch(cx);
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, 0.4 * size_of(cx), pitch);
    }
}

// =============================================================================================
// Fuse
// =============================================================================================

/// `canExplode`: explosion data, alive and not primed.
fn can_explode(cx: &MobCtx<'_>) -> bool {
    data(cx.mob()).is_some_and(|sulfur| sulfur.explosion.is_some() && !sulfur.is_primed())
        && cx.is_alive()
}

/// `primeTime(imminent)`: with explosion data, alive, `tnt_explodes` on and not primed, the
/// fuse starts (an imminent one is short, `E.nextInt(max(1, fuse / 4)) + fuse / 8`), the cube
/// becomes permanently invulnerable and the primed sound plays. Whether it primed.
pub fn prime_time(cx: &mut MobCtx<'_>, imminent: bool) -> bool {
    let Some(explosion) = data(cx.mob()).and_then(|sulfur| sulfur.explosion) else {
        return false;
    };
    if !can_explode(cx) || !cx.rules().tnt_explodes {
        return false;
    }
    let fuse = explosion.fuse;
    let fuse_time = if imminent {
        cx.e().next_int((fuse / 4).max(1)) + fuse / 8
    } else {
        fuse
    };
    cx.base_mut().invulnerable = true;
    set_fuse(cx, fuse_time, true);
    make_sound(cx, "minecraft:entity.tnt.primed");
    cx.game_event(GameEvent::PRIME_FUSE);
    true
}

/// `canExplode` of the cube `id` (`SulfurCube.canExplode`: explosion data, alive, not primed),
/// for callers outside the mob tick that pick the first cube they may prime.
pub fn can_explode_at(world: &mut dyn BlockWorld, id: i32) -> bool {
    let mut players = crate::entity::players::NoPlayers;
    let cx = MobCtx {
        world: &mut *world,
        players: &mut players,
        id,
    };
    can_explode(&cx)
}

/// [`prime_time`] of the cube `id` for a caller outside the mob tick (a dispenser priming the
/// cube in front of it, `primeTime(false)`).
pub fn prime_time_at(world: &mut dyn BlockWorld, id: i32) -> bool {
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    prime_time(&mut cx, false)
}

/// `setFuse` (and `MAX_FUSE` when `synched`).
fn set_fuse(cx: &mut MobCtx<'_>, fuse: i32, synched: bool) {
    if let Some(sulfur) = data_mut(cx.mob_mut()) {
        sulfur.fuse = fuse;
        if synched {
            sulfur.max_fuse = fuse;
        }
    }
    if synched {
        let id = cx.id;
        if let Some(entity) = cx.world.context().entities.get_mut(id) {
            super::super::spawn::sync_data(entity);
        }
    }
}

/// Paper's reset of a fuse the game cleared or a cancelled explosion: not primed, vulnerable.
fn reset_fuse(cx: &mut MobCtx<'_>) {
    set_fuse(cx, -1, true);
    cx.base_mut().invulnerable = false;
}

/// `tickFuse`: the countdown; at 0 the explosion. `true` when the cube left the level.
fn tick_fuse(cx: &mut MobCtx<'_>) -> bool {
    let Some(sulfur) = data_mut(cx.mob_mut()) else {
        return false;
    };
    if sulfur.fuse > 0 {
        sulfur.fuse -= 1;
    }
    let (fuse, explosion, primed) = (sulfur.fuse, sulfur.explosion, sulfur.is_primed());
    match explosion {
        Some(explosion) if fuse == 0 => explode(cx, explosion),
        None if primed && cx.base().tick_count > 1 => {
            reset_fuse(cx);
            false
        }
        _ => false,
    }
}

/// The explosion of a cube whose fuse ran out (Paper's `ExplosionPrimeEvent` first: a cancel
/// resets the fuse). The cube dies, its on-death effects trigger and it leaves the level.
fn explode(cx: &mut MobCtx<'_>, explosion: ExplosionData) -> bool {
    let rules = cx.rules();
    if rules.tnt_explodes {
        #[allow(clippy::cast_precision_loss, reason = "a small power")]
        let power = explosion.power as f32;
        let event = ExplosionPrime {
            entity: cx.id,
            radius: power,
            fire: explosion.causes_fire,
        };
        let hooks = cx.hooks();
        let scope = cx.world.context_ref().hook_scope();
        let (radius, fire) = match hooks.ask(|hooks| hooks.explosion_prime(scope, &event)) {
            Decision::Cancel => {
                reset_fuse(cx);
                return false;
            }
            Decision::Modify(changed) => changed,
            Decision::Allow => (event.radius, event.fire),
        };
        cx.mob_mut().living.dead = true;
        let me = EntityRef::Stored(cx.id);
        let feet = cx.base().pos;
        let centre = Vec3::new(
            feet.x,
            feet.y + f64::from(cx.base().height) * 0.0625,
            feet.z,
        );
        let interaction = if rules.mob_griefing {
            explosion::tnt_interaction(&rules)
        } else {
            BlockInteraction::Keep
        };
        let mut params = ExplosionParams {
            center: centre,
            radius,
            fire,
            interaction,
            source: Some(me),
            damage_source: None,
            damage: ExplosionDamage::DEFAULT,
            particles: ExplosionVisuals::DEFAULT,
            sets_impulse: false,
            indirect_source: None,
        };
        let mut source = explosion::damage_source(cx.world.as_dyn(), &params);
        source.position = Some(feet);
        params.damage_source = Some(source);
        explosion::explode(cx.world, params);
    } else {
        cx.mob_mut().living.dead = true;
    }
    // `triggerOnDeathMobEffects(KILLED)`, then `discard()`.
    super::super::oozing_on_removed(cx.world, cx.id);
    super::super::remove_mob(cx.world, cx.id, RemovalReason::Discarded);
    true
}

/// `primeWhenOnPoweredPosition`: a cube that can explode in a block that is powered (or next to
/// a power source) primes.
fn prime_when_powered(cx: &mut MobCtx<'_>) {
    if !can_explode(cx) {
        return;
    }
    let here = cx.base().block_pos();
    let own = crate::redstone::signal::wire_power(cx.world.state(here));
    let signal =
        crate::redstone::signal::get_best_neighbor_signal(cx.world.as_dyn(), here).max(own);
    if signal != 0 {
        prime_time(cx, false);
    }
}

// =============================================================================================
// Tick hooks
// =============================================================================================

/// `customServerAiStep`: the pickup and push-sound timers count down; a cube with a body item
/// keeps its yaw within 45 degrees of a multiple of 90 (`SulfurCubeLookControl`).
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (brain, ());
    let mob = cx.mob.mob_mut();
    let has_body = data(mob).is_some_and(|sulfur| sulfur.has_body);
    if let Some(sulfur) = data_mut(mob) {
        if sulfur.pickup_timer > 0 {
            sulfur.pickup_timer -= 1;
        }
        if sulfur.push_sound_cooldown > 0 {
            sulfur.push_sound_cooldown -= 1;
        }
    }
    if has_body {
        let yaw = cx.mob.base().yaw;
        let fixed = yaw - wrap_degrees_90(yaw);
        cx.mob.base_mut().yaw = fixed;
        cx.mob.mob_mut().mob.body.head_yaw = fixed;
    }
}

/// `Mth.wrapDegrees90`.
fn wrap_degrees_90(angle: f32) -> f32 {
    let mut normalized = angle % 90.0;
    if normalized >= 45.0 {
        normalized -= 90.0;
    }
    if normalized < -45.0 {
        normalized += 90.0;
    }
    normalized
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep`: the push of every player touching the cube (vanilla runs it
/// from the player's tick, `playerTouch`).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    if !cx.is_alive() || !data(cx.mob()).is_some_and(|sulfur| sulfur.has_body) {
        return;
    }
    let own = cx.base().bounding_box();
    let store = &cx.world.context_ref().entities;
    let touching: Vec<crate::world::PlayerFacts> = cx
        .world
        .players()
        .iter()
        .filter(|player| player.alive && !player.spectator)
        .filter(|player| {
            // `Player.aiStep`'s touch area: the box grown by (1, 0.5, 1), or for a rider
            // the box joined with its vehicle's, grown sideways only.
            let ridden = player
                .vehicle
                .and_then(|vehicle| store.get(vehicle))
                .map(Entity::bounding_box);
            let mut b = player.bounding_box;
            if let Some(vehicle) = ridden {
                for axis in 0..3 {
                    b[axis] = b[axis].min(vehicle[axis]);
                    b[axis + 3] = b[axis + 3].max(vehicle[axis + 3]);
                }
            }
            let up = if ridden.is_some() { 0.0 } else { 0.5 };
            let area = [
                b[0] - 1.0,
                b[1] - up,
                b[2] - 1.0,
                b[3] + 1.0,
                b[4] + up,
                b[5] + 1.0,
            ];
            own[0] < area[3]
                && own[3] > area[0]
                && own[1] < area[4]
                && own[4] > area[1]
                && own[2] < area[5]
                && own[5] > area[2]
        })
        .copied()
        .collect();
    for player in touching {
        player_push(cx, &player);
    }
}

/// `playerPush(player)` (see the module documentation).
fn player_push(cx: &mut MobCtx<'_>, player: &crate::world::PlayerFacts) {
    let Some(sulfur) = data(cx.mob()) else {
        return;
    };
    if !sulfur.has_body {
        return;
    }
    let sound = sulfur.sound;
    let cooldown = sulfur.push_sound_cooldown;
    let own = cx.base().pos;
    let height = f64::from(cx.base().height);
    // A rider pushes with its root vehicle's position and box.
    let ridden = player.vehicle.and_then(|vehicle| {
        let root = push::root_vehicle(cx.world.as_dyn(), vehicle);
        let entity = cx.world.context_ref().entities.get(root)?;
        Some((entity.base.pos, entity.bounding_box()[4]))
    });
    let (feet, pusher_top) = ridden.unwrap_or((player.feet, player.bounding_box[4]));
    let to_pusher = Vec3::new(own.x - feet.x, own.y - feet.y, own.z - feet.z);
    let horizontal = (to_pusher.x * to_pusher.x + to_pusher.z * to_pusher.z).sqrt();
    if !(horizontal < PUSH_DISTANCE && feet.y <= own.y + height && pusher_top > own.y) {
        return;
    }
    let resistance = cx.attribute(names::KNOCKBACK_RESISTANCE);
    let knockback = (1.0 - resistance).max(0.0);
    let direction = if horizontal < 1.0e-5 {
        Vec3::ZERO
    } else {
        Vec3::new(
            to_pusher.x / horizontal * knockback,
            0.0,
            to_pusher.z / horizontal * knockback,
        )
    };
    let speed = riding::player_known_speed(
        cx.world.as_dyn(),
        player.entity_id,
        player.vehicle,
        player.known_movement,
    );
    let speed = (speed.x * speed.x + speed.y * speed.y + speed.z * speed.z).sqrt();
    let scale = f64::from(if player.vehicle.is_some() {
        0.16_f32
    } else {
        0.3_f32
    });
    let player_speed = (speed * 2.0 * scale).clamp(0.0, MAX_PLAYER_PUSH_SPEED);
    let on_ground = cx.base().on_ground;
    let vertical = if on_ground {
        knockback * f64::from(0.3_f32)
    } else {
        0.0
    };
    let push = Vec3::new(
        direction.x * player_speed,
        vertical * player_speed,
        direction.z * player_speed,
    );
    let threshold = f64::from(sound.threshold);
    let length_sqr = push.x * push.x + push.y * push.y + push.z * push.z;
    if length_sqr > threshold * threshold && cooldown <= 0 {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
        let ticks = (sound.cooldown * 20.0) as i32;
        if let Some(sulfur) = data_mut(cx.mob_mut()) {
            sulfur.push_sound_cooldown = ticks;
        }
        make_push_sound(cx, sound.push);
    }
    let base = cx.base_mut();
    base.motion = Vec3::new(
        base.motion.x + push.x,
        base.motion.y + push.y,
        base.motion.z + push.z,
    );
    base.needs_sync = true;
    contact_damage(cx, EntityRef::Player(player.entity_id));
}

/// `playSound(event)` at the cube with the volume `0.4 × size` and the pitch 1.
fn make_push_sound(cx: &mut MobCtx<'_>, name: &str) {
    if let Some(sound) = sound_id(name) {
        cx.sound(sound, 0.4 * size_of(cx), 1.0);
    }
}

/// `applyContactDamage(entity)`: each contact damage of the archetypes hurts `victim` (the
/// cube is the attacker for a player, or when the damage is attributed to it).
pub fn contact_damage(cx: &mut MobCtx<'_>, victim: EntityRef) {
    let Some(sulfur) = data(cx.mob()) else {
        return;
    };
    if sulfur.contacts.is_empty() {
        return;
    }
    let contacts = sulfur.contacts.clone();
    let me = EntityRef::Stored(cx.id);
    for contact in contacts {
        let attacker =
            (contact.attribute_to_source || matches!(victim, EntityRef::Player(_))).then_some(me);
        let source = DamageSource {
            kind: contact.damage_type.to_owned(),
            direct: attacker,
            causing: attacker,
            position: None,
        };
        cx.hurt(victim, &source, contact.amount);
    }
}

/// The species part of `tick` before the living tick: the fuse, the powered position, the
/// squish step and the body slot. `true` when the cube left the level.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    if tick_fuse(cx) {
        return true;
    }
    prime_when_powered(cx);
    slime::before_tick(cx.world, cx.id);
    refresh_body(cx);
    false
}

/// The species part of `tick` after the living tick: the landing squish.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    slime::after_tick(cx.world, cx.players, cx.id);
}

/// `travelInFluid`'s buoyancy for the stored mob `id` with the fluid heights of its tick: a
/// cube with a floating archetype in water or lava is lifted by the part of the fluid's height
/// above a fifth of its own, wobbling with the tick count (at most 1 block counts).
pub fn buoyancy(
    world: &mut dyn BlockWorld,
    id: i32,
    fluids: crate::entity::physics::fluid::FluidHeights,
) {
    if !(fluids.in_water || fluids.in_lava) {
        return;
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Some(sulfur) = data(mob) else {
        return;
    };
    if !(sulfur.has_body && sulfur.floats) {
        return;
    }
    let height = if fluids.in_water {
        fluids.water
    } else {
        fluids.lava
    };
    #[allow(clippy::cast_precision_loss, reason = "a tick count")]
    let wobble = 0.2_f32 * crate::util::mth::sin(entity.base.tick_count as f32 * 0.4);
    let immersion = height - f64::from(entity.base.height) * 0.2 + f64::from(wobble);
    if immersion > 0.0 {
        let lift = immersion.min(1.0) * f64::from(0.04_f32);
        let motion = entity.base.motion;
        entity.base.motion = Vec3::new(motion.x, motion.y + lift, motion.z);
    }
}

// =============================================================================================
// Hurt and knockback
// =============================================================================================

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// `hurtServer` before the living one: with a body item, fire and burning arrows prime a cube
/// that can explode, explosions prime it with a short fuse, and the damage types of
/// `#sulfur_cube_with_block_immune_to` only push it (the hurt counts as dealt).
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let has_body = match &world.context_ref().entities.get(id)?.kind {
        EntityKind::Mob(mob) => data(mob)?.has_body,
        _ => return None,
    };
    if !has_body {
        return None;
    }
    let burning_arrow = source.direct.is_some_and(|direct| match direct {
        EntityRef::Stored(direct) => {
            world
                .context_ref()
                .entities
                .get(direct)
                .is_some_and(|entity| {
                    matches!(&entity.kind, EntityKind::Projectile(p) if p.kind.is_arrow())
                        && entity.base.remaining_fire_ticks > 0
                })
        }
        EntityRef::Player(_) => false,
    });
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut players,
        id,
    };
    if can_explode(&cx) {
        if source.is_tagged("minecraft:is_fire") || burning_arrow {
            prime_time(&mut cx, false);
        } else if source.is_tagged("minecraft:is_explosion") {
            prime_time(&mut cx, true);
        }
    }
    if !source.is_tagged("minecraft:sulfur_cube_with_block_immune_to") {
        return None;
    }
    if !source.is_tagged("minecraft:no_knockback") {
        let me = cx.base().pos;
        let from = source
            .position
            .or_else(|| attacker_pose(cx.world.as_dyn(), source.direct?).map(|(_, feet)| feet));
        let (x, z) = from.map_or((0.0, 0.0), |from| (from.x - me.x, from.z - me.z));
        if let Some(motion) = hurt_motion(cx.world.as_dyn(), id, source, x, z, amount) {
            let base = cx.base_mut();
            base.motion = motion;
            base.needs_sync = true;
        }
    }
    Some(HurtOutcome {
        hurt: true,
        ..HurtOutcome::default()
    })
}

/// The eyes and the feet of the entity `who` (a player or a stored mob).
fn attacker_pose(world: &dyn BlockWorld, who: EntityRef) -> Option<(Vec3, Vec3)> {
    match who {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| (player.eyes, player.feet)),
        EntityRef::Stored(id) => {
            let entity = world.context_ref().entities.get(id)?;
            let (_, _, eye) = match &entity.kind {
                EntityKind::Mob(mob) => super::super::scaled_dimensions(
                    entity.base.type_id,
                    &mob.species,
                    mob.is_baby(),
                    super::super::scale_of(mob),
                ),
                _ => (0.0, 0.0, 0.0),
            };
            Some((super::super::eye_at(entity.base.pos, eye), entity.base.pos))
        }
    }
}

/// `knockback(power, x, z, source, damage, false)` of the sulfur cube `id` with a body item and
/// a source entity: its new motion, `None` for any other hurt (the default knockback applies).
fn hurt_motion(
    world: &dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    x: f64,
    z: f64,
    damage: f32,
) -> Option<Vec3> {
    let cause = source.causing?;
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let sulfur = data(mob)?;
    if !sulfur.has_body {
        return None;
    }
    let (eye, feet) = attacker_pose(world, cause)?;
    let box_ = entity.base.bounding_box();
    let center = Vec3::new(
        box_[0].midpoint(box_[3]),
        box_[1].midpoint(box_[4]),
        box_[2].midpoint(box_[5]),
    );
    let aim = normalize(Vec3::new(
        center.x - eye.x,
        center.y - eye.y,
        center.z - eye.z,
    ));
    Some(knockback_motion(&Knock {
        xd: x,
        zd: z,
        damage,
        power: 0.4,
        from_effect: false,
        resistance: mob.living.attributes.value(names::KNOCKBACK_RESISTANCE),
        motion: entity.base.motion,
        modifier: sulfur.knockback,
        attacker_eye: eye,
        attacker_look: aim,
        attacker_feet: feet,
        target_feet: entity.base.pos,
        target_center: center,
        height: entity.base.height,
    }))
}

/// The knockback pipeline's entry for a living entity of type sulfur cube: the new motion of
/// the cube `ctx` hit by `source` with a source entity while it holds an item, and the hit
/// sound; `None` when the default knockback applies.
pub fn hurt_knockback(
    ctx: &mut dyn crate::living::LivingCtx,
    source: &DamageSource,
    x: f64,
    z: f64,
    damage: f32,
) -> Option<Vec3> {
    if ctx.entity_type() != "minecraft:sulfur_cube" {
        return None;
    }
    let id = ctx.entity_id();
    let motion = hurt_motion(ctx.world().as_dyn(), id, source, x, z, damage)?;
    let hit = match &ctx.world().context_ref().entities.get(id)?.kind {
        EntityKind::Mob(mob) => data(mob)?.sound.hit,
        _ => return None,
    };
    if let Some(sound) = sound_id(hit) {
        ctx.events().push(crate::living::LivingEvent::Sound {
            sound,
            volume: 1.0,
            pitch: 1.0,
            exclude_self: false,
        });
    }
    Some(motion)
}

/// The inputs of [`knockback_motion`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Knock {
    /// The hit direction x (the source minus the cube).
    pub xd: f64,
    /// The hit direction z.
    pub zd: f64,
    /// The damage.
    pub damage: f32,
    /// The knockback power (0.4 of a hurt).
    pub power: f64,
    /// Whether the knockback comes from an effect.
    pub from_effect: bool,
    /// The cube's knockback resistance.
    pub resistance: f64,
    /// The cube's motion.
    pub motion: Vec3,
    /// The archetype's knockback modifier (horizontal, vertical).
    pub modifier: (f32, f32),
    /// The attacker's eyes.
    pub attacker_eye: Vec3,
    /// The attacker's normalised look direction.
    pub attacker_look: Vec3,
    /// The attacker's feet.
    pub attacker_feet: Vec3,
    /// The cube's feet.
    pub target_feet: Vec3,
    /// The cube's box centre.
    pub target_center: Vec3,
    /// The cube's height.
    pub height: f32,
}

/// `Vec3.normalize`: zero below 1e-5.
fn normalize(v: Vec3) -> Vec3 {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < 1.0e-5 {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}

/// `Vec2.rotate(angle)` of `(x, y)`.
fn rotate(x: f32, y: f32, angle: f64) -> (f32, f32) {
    let cosine = crate::interaction::place_context::mth_cos(angle);
    let sine = crate::interaction::place_context::mth_sin(angle);
    (x * cosine - y * sine, y * cosine + x * sine)
}

/// `Mth.clampedMap(value, from_min, from_max, to_min, to_max)`.
fn clamped_map(value: f64, from_min: f64, from_max: f64, to_min: f64, to_max: f64) -> f64 {
    let factor = (value - from_min) / (from_max - from_min);
    if factor < 0.0 {
        to_min
    } else if factor > 1.0 {
        to_max
    } else {
        to_min + factor * (to_max - to_min)
    }
}

/// `SulfurCube.knockback` with a body item (see the module documentation): the hit's power is
/// the archetype's, turned by the horizontal angle between the attacker's look and the cube
/// (scale 1.6), traded between the axes by where the look meets the cube's height (scale 0.5)
/// and rotated by the vertical angle between the two feet (scale 0.8), then scaled by
/// `sqrt(damage)`, the resistance and 0.4; the motion loses the horizontal part and gains
/// 1.2 times the vertical one.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's float arithmetic"
)]
pub fn knockback_motion(k: &Knock) -> Vec3 {
    let (original_h, original_v) = k.modifier;
    let (mut horizontal, mut vertical) = (original_h, original_v);
    // The horizontal angle between the look and the direction to the cube.
    let to_target = normalize(Vec3::new(
        k.target_center.x - k.attacker_eye.x,
        k.target_center.y - k.attacker_eye.y,
        k.target_center.z - k.attacker_eye.z,
    ));
    let look = k.attacker_look;
    let angle_diff = crate::util::mth::atan2(
        look.x * to_target.z - look.z * to_target.x,
        look.x * to_target.x + look.z * to_target.z,
    ) as f32;
    let (xd, zd) = rotate(k.xd as f32, k.zd as f32, f64::from(angle_diff * 1.6));
    // The vertical hit angle.
    let half = 0.5 * k.height;
    let top = Vec3::new(
        k.target_center.x,
        k.target_center.y + f64::from(half),
        k.target_center.z,
    );
    let bottom = Vec3::new(
        k.target_center.x,
        k.target_center.y - f64::from(half),
        k.target_center.z,
    );
    let to_top = normalize(Vec3::new(
        top.x - k.attacker_eye.x,
        top.y - k.attacker_eye.y,
        top.z - k.attacker_eye.z,
    ));
    let to_bottom = normalize(Vec3::new(
        bottom.x - k.attacker_eye.x,
        bottom.y - k.attacker_eye.y,
        bottom.z - k.attacker_eye.z,
    ));
    let factor = clamped_map(look.y, to_top.y, to_bottom.y, -1.0, 1.0) as f32;
    let mut ratio = (factor * 0.5).abs();
    if factor < 0.0 {
        ratio = -ratio;
    }
    horizontal *= 1.0 - ratio;
    vertical *= 1.0 + ratio;
    // The vertical angle between the two feet.
    let delta = Vec3::new(
        k.target_feet.x - k.attacker_feet.x,
        k.target_feet.y - k.attacker_feet.y,
        k.target_feet.z - k.attacker_feet.z,
    );
    let angle =
        crate::util::mth::atan2(-delta.y, (delta.x * delta.x + delta.z * delta.z).sqrt()) as f32;
    let (mut rotated_h, mut rotated_v) = rotate(horizontal, vertical, f64::from(-angle * 0.8));
    let horizontal_ratio = if original_h > 0.0 {
        rotated_h.abs() / original_h
    } else {
        0.0
    };
    let vertical_ratio = if original_v > 0.0 {
        rotated_v.abs() / original_v
    } else {
        0.0
    };
    let max_ratio = horizontal_ratio.max(vertical_ratio);
    if max_ratio > 1.0 {
        rotated_h *= 1.0 / max_ratio;
        rotated_v *= 1.0 / max_ratio;
    }
    // The power.
    let effect = if k.from_effect {
        k.power as f32 * 0.25
    } else {
        1.0
    };
    let multiplier = k.damage.sqrt() * effect;
    let mut horizontal_power = rotated_h * multiplier;
    let mut vertical_power = rotated_v * multiplier;
    let resistance = (1.0 - k.resistance) as f32;
    horizontal_power *= resistance;
    vertical_power *= resistance;
    horizontal_power *= 0.4;
    let horizontal_power = horizontal_power.clamp(-128.0, 128.0);
    let vertical_power = vertical_power.clamp(-128.0, 128.0);
    let direction = normalize(Vec3::new(f64::from(xd), 0.0, f64::from(zd)));
    Vec3::new(
        k.motion.x - direction.x * f64::from(horizontal_power),
        k.motion.y + f64::from(vertical_power) * 1.2,
        k.motion.z - direction.z * f64::from(horizontal_power),
    )
}

// =============================================================================================
// Interaction
// =============================================================================================

/// `mobInteract` (see the module documentation).
#[allow(clippy::too_many_lines, reason = "the branches of one vanilla method")]
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if cx.mob().is_baby() {
        if item_tagged(item, FOOD) && super::super::breeding::can_age_up(cx.mob()) {
            cx.use_player_item();
            let current = super::super::breeding::age(cx.mob());
            super::super::breeding::age_up(
                cx,
                super::super::breeding::speed_up_seconds_when_feeding(-current),
                true,
            );
            make_sound(cx, "minecraft:entity.small_sulfur_cube.eat");
            return InteractionResult::Success(SwingSource::Client);
        }
        return super::super::breeding::interact(cx, player, hand);
    }
    let Some(sulfur) = data(cx.mob()) else {
        return InteractionResult::Pass;
    };
    if sulfur.is_primed() {
        return InteractionResult::Pass;
    }
    let (has_body, can_explode_now) = (sulfur.has_body, can_explode(cx));
    let name = item.name();
    let igniter = name == "minecraft:flint_and_steel" || name == "minecraft:fire_charge";
    if !(can_explode_now && igniter) {
        if name == "minecraft:shears" && has_body {
            let sheared = shear(cx, player, hand);
            if sheared.consumes_action() {
                cx.wear_held(1);
            }
            return sheared;
        }
        if is_swallowable(item) {
            let offered = cx.held_stack(player, hand).copy_with_count(1);
            return if equip_item(cx, offered) {
                cx.consume_held();
                cx.game_event(GameEvent::ENTITY_INTERACT);
                InteractionResult::Success(SwingSource::Server)
            } else {
                InteractionResult::Pass
            };
        }
        return bucket_pickup(cx, player, hand, item);
    }
    if !cx.rules().tnt_explodes {
        return InteractionResult::Pass;
    }
    prime_time(cx, false);
    if name == "minecraft:flint_and_steel" {
        cx.wear_held(1);
    } else {
        cx.consume_held();
    }
    // `player.awardStat(Stats.ITEM_USED.get(heldItem.getItem()))` after priming.
    cx.world
        .context()
        .award
        .award(player, crate::stat::StatKind::Used, name, 1);
    InteractionResult::Success(SwingSource::Server)
}

/// `Shearable.shear` of the cube in `cx` with the player `player`'s shears: Paper's
/// `player.shear_entity` hook (a cancel passes), then the body item drops at the cube (a
/// block above its feet... at its passenger attachment, taken as its height), the slot
/// empties, the eject sound plays and the pickup timer becomes 100. A client swing.
fn shear(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let event = ShearEntity {
        player: player_ref(cx, player),
        entity: cx.id,
        item: ItemRef {
            item: "minecraft:shears",
            count: 1,
        },
        main_hand: hand == Hand::Main,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if hooks
        .ask(|hooks| hooks.shear_entity(scope, &event))
        .is_cancelled()
    {
        return InteractionResult::Pass;
    }
    let body = cx.mob().mob.equipment.get(EquipmentSlot::Body).clone();
    let fact = super::super::tame::fact_of_cx(cx);
    eject_body_item(cx);
    cx.game_event_by(GameEvent::SHEAR, EntityRef::Player(player));
    cx.world.context().award.trigger_facts(
        player,
        crate::award::trigger::PLAYER_SHEARED_EQUIPMENT,
        crate::award::TriggerFacts {
            item: Some(body),
            entity: Some(fact),
            ..crate::award::TriggerFacts::default()
        },
    );
    InteractionResult::Success(SwingSource::Client)
}

/// `Shearable.shear(level, SoundSource.BLOCKS, tool)` for a dispenser (no player,
/// no `player_sheared_equipment` trigger): the body item ejects. Whether the
/// cube held one (`readyForShearing`).
pub fn shear_for_dispenser(cx: &mut MobCtx<'_>, by: DispenserShear) -> bool {
    if cx.mob().mob.equipment.get(EquipmentSlot::Body).is_empty() {
        return false;
    }
    if !super::cow::may_dispense_shear(cx, by) {
        return false;
    }
    eject_body_item(cx);
    true
}

/// The shear's body: the item out of the slot and into the level, the eject sound, the timer.
fn eject_body_item(cx: &mut MobCtx<'_>) {
    let stack = cx.mob().mob.equipment.get(EquipmentSlot::Body).clone();
    clear_body_item(cx);
    let height = f64::from(cx.base().height);
    super::sheep::spawn_with_offset(cx, stack, height);
    if let Some(sound) = sound_id("minecraft:entity.sulfur_cube.eject") {
        cx.sound(sound, 0.4 * size_of(cx), 1.0);
    }
    if let Some(sulfur) = data_mut(cx.mob_mut()) {
        sulfur.pickup_timer = PICKUP_TIMER_DURATION;
    }
}

/// [`equip_item`] for a dispenser (no player stands behind it): the cube `id` takes one
/// of `held` into its body slot. `equipItem` itself uses no player.
pub fn equip_item_at(world: &mut dyn BlockWorld, id: i32, held: &ItemStack) -> bool {
    let is_cube =
        world.context_ref().entities.get(id).is_some_and(
            |entity| matches!(&entity.kind, EntityKind::Mob(mob) if data(mob).is_some()),
        );
    if !is_cube {
        return false;
    }
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut crate::entity::players::NoPlayers,
        id,
    };
    equip_item(&mut cx, held.copy_with_count(1))
}

/// `equipItem(heldItem)`: refused for a baby and for the item it already holds; otherwise a
/// held item drops, the new one takes the slot and the absorb sound plays.
pub fn equip_item(cx: &mut MobCtx<'_>, held: ItemStack) -> bool {
    if cx.mob().is_baby() {
        return false;
    }
    let body = cx.mob().mob.equipment.get(EquipmentSlot::Body).clone();
    if !body.is_empty() {
        if body.item() == held.item() {
            return false;
        }
        let height = f64::from(cx.base().height);
        super::sheep::spawn_with_offset(cx, body, height);
    }
    set_body_item(cx, held);
    if let Some(sound) = sound_id("minecraft:entity.sulfur_cube.absorb") {
        let pitch = super::super::sounds::voice_pitch(cx);
        cx.sound(sound, 0.4 * size_of(cx), pitch);
    }
    true
}

// =============================================================================================
// Buckets
// =============================================================================================

/// `Bucketable.bucketMobPickup` for an empty bucket (see the module documentation), after
/// Paper's `player.bucket_entity` hook (a cancel fails). The hand takes
/// [`bucket_stack`].
fn bucket_pickup(cx: &mut MobCtx<'_>, player: i32, hand: Hand, item: ItemId) -> InteractionResult {
    if item.name() != BUCKET || !cx.is_alive() {
        return InteractionResult::Pass;
    }
    let Some(entity) = cx.entity() else {
        return InteractionResult::Pass;
    };
    let Some(bucket) = bucket_stack(entity) else {
        return InteractionResult::Pass;
    };
    let event = BucketEntity {
        player: player_ref(cx, player),
        entity: cx.id,
        entity_type: crate::entity::types::type_name(cx.type_id()).unwrap_or(""),
        bucket: ItemRef {
            item: BUCKET,
            count: 1,
        },
        result: ItemRef {
            item: bucket.item().name(),
            count: 1,
        },
        main_hand: hand == Hand::Main,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.bucket_entity(scope, &event)),
        Decision::Cancel
    ) {
        cx.refuse_held_bucket();
        return InteractionResult::Fail;
    }
    if let Some(sound) = sound_id("minecraft:item.bucket.fill_sulfur_cube") {
        cx.sound(sound, 1.0, 1.0);
    }
    cx.fill_bucket_with_mob(bucket);
    super::super::remove_mob(cx.world, cx.id, RemovalReason::Discarded);
    InteractionResult::Success(SwingSource::Client)
}

/// `getBucketItemStack` filled by `saveToBucketTag` for the cube `entity`: the sulfur cube
/// bucket with `bucket_entity_data` (the default keys, `age` and `age_locked`), the custom name
/// and `sulfur_cube_content` (the body item); `None` for any other entity.
pub fn bucket_stack(entity: &Entity) -> Option<ItemStack> {
    let EntityKind::Mob(holder) = &entity.kind else {
        return None;
    };
    let cube = data(holder)?;
    let mut bucket = ItemStack::of(ItemId::from_name("minecraft:sulfur_cube_bucket")?, 1);
    let mut saved_tag = Compound::new();
    // The default flags in their fixed written order; a primed cube loses the
    // invulnerability flag even while invulnerable.
    let default_flags = [
        ("NoAI", holder.mob.no_ai),
        ("Silent", entity.base.silent),
        ("NoGravity", entity.base.no_gravity),
        ("Glowing", entity.base.glowing),
        (
            "Invulnerable",
            entity.base.invulnerable && !cube.is_primed(),
        ),
        ("PersistenceRequired", holder.mob.persistence_required),
    ];
    for (key, present) in default_flags {
        if present {
            saved_tag.insert(key, true);
        }
    }
    saved_tag.insert("Health", holder.living.health);
    let (cube_age, age_is_locked) = holder
        .mob
        .ageable
        .map_or((0, false), |ageable| (ageable.age, ageable.age_locked));
    saved_tag.insert("age", cube_age);
    saved_tag.insert("age_locked", age_is_locked);
    bucket.set(
        ComponentType::BUCKET_ENTITY_DATA,
        ComponentValue::Nbt(Arc::new(CustomData(saved_tag))),
    );
    super::super::bucket::name_bucket(&mut bucket, entity);
    let filling = holder.mob.equipment.get(EquipmentSlot::Body);
    if !filling.is_empty() {
        bucket.set(
            ComponentType::SULFUR_CUBE_CONTENT,
            ComponentValue::SulfurCubeContent(Arc::new(ItemStackTemplate {
                item: filling.item(),
                count: filling.count(),
                patch: filling.patch().clone(),
            })),
        );
    }
    Some(bucket)
}

/// `loadFromBucketTag` and `setFromBucket(true)` on the new cube `entity` from the bucket
/// `stack` (`applyImplicitComponents` sets the body item from the content component).
pub fn load_from_bucket(entity: &mut Entity, stack: &ItemStack) {
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if let Some(sulfur) = data_mut(mob) {
        sulfur.from_bucket = true;
    }
    if let Some(ComponentValue::SulfurCubeContent(template)) =
        stack.get(ComponentType::SULFUR_CUBE_CONTENT)
    {
        let body = template.create();
        mob.mob.equipment.set(EquipmentSlot::Body, body);
        mob.mob.drop_chances.set(EquipmentSlot::Body, 2.0);
    }
    if let Some(ComponentValue::Nbt(data)) = stack.get(ComponentType::BUCKET_ENTITY_DATA) {
        let tag = &data.0;
        if let Some(value) = tag.boolean("NoAI") {
            mob.mob.no_ai = value;
        }
        if let Some(value) = tag.boolean("Silent") {
            entity.base.silent = value;
        }
        if let Some(value) = tag.boolean("NoGravity") {
            entity.base.no_gravity = value;
        }
        if let Some(value) = tag.boolean("Glowing") {
            entity.base.glowing = value;
        }
        if let Some(value) = tag.boolean("Invulnerable") {
            entity.base.invulnerable = value;
        }
        if tag.boolean("PersistenceRequired") == Some(true) {
            mob.mob.persistence_required = true;
        }
        if let Some(health) = tag.float("Health") {
            let max = mob.living.max_health();
            mob.living.health = health.clamp(0.0, max);
        }
        if let Some(age) = tag.int("age")
            && let Some(ageable) = mob.mob.ageable.as_mut()
        {
            ageable.age = age;
        }
        if let Some(locked) = tag.boolean("age_locked")
            && let Some(ageable) = mob.mob.ageable.as_mut()
        {
            ageable.age_locked = locked;
        }
    }
}

/// `MobBucketItem.spawn` of the sulfur cube bucket `stack` at `pos`: the cube stands on the
/// collision top of the block (or its bottom when it has none), with a yaw from `L`, its
/// `finalizeSpawn` (reason `BUCKET`, size by its age), the bucket's data and the `entity.spawn`
/// hook; then its ambient sound. `None` when nothing was added.
pub fn spawn_from_bucket(
    world: &mut dyn BlockWorld,
    stack: &ItemStack,
    pos: BlockPos,
) -> Option<i32> {
    let type_id = crate::entity::types::type_id("minecraft:sulfur_cube")?;
    let top = crate::blocks::support::collision_shape(world.state(pos))
        .iter()
        .map(|aabb| aabb[4])
        .fold(0.0_f64, f64::max)
        .min(1.0);
    let at = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + top,
        f64::from(pos.z) + 0.5,
    );
    let mut entity = super::super::spawn::create(world, type_id, at);
    let yaw = crate::entity::ai::control::wrap_degrees(world.context().random.next_float() * 360.0);
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
    }
    let reason = SpawnReason::Bucket;
    super::super::spawn::finalize_spawn(world, &mut entity, reason, &mut SpawnGroupData::default());
    load_from_bucket(&mut entity, stack);
    // `setAge` of the loaded age: a bucketed baby stays one, an adult grows to size 2.
    let baby = matches!(&entity.kind, EntityKind::Mob(mob) if mob.is_baby());
    slime::set_size_entity(&mut entity, if baby { 1 } else { 2 }, false);
    let id = super::super::spawn::add_mob(world, entity, reason)?;
    super::super::spawn::play_ambient_sound(world, id);
    Some(id)
}

// =============================================================================================
// The other hooks
// =============================================================================================

/// The mob's sound events: the hurt and death sounds by size, no ambient sound, and no step
/// sound while it holds an item.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let tiny = mob.species.cube().is_none_or(SlimeData::is_tiny);
    let (hurt, death) = if tiny {
        (
            "minecraft:entity.small_sulfur_cube.hurt",
            "minecraft:entity.small_sulfur_cube.death",
        )
    } else {
        (
            "minecraft:entity.sulfur_cube.hurt",
            "minecraft:entity.sulfur_cube.death",
        )
    };
    MobSoundSet {
        ambient: None,
        hurt: sound_id(hurt),
        death: sound_id(death),
        step: None,
    }
}

/// `getBaseExperienceReward`: 0 for a baby, else `1 + E.nextInt(2)`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    if cx.mob().is_baby() {
        0
    } else {
        1 + cx.e().next_int(2)
    }
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// The species' own move control: with a body item it does nothing (the cube stands), else the
/// cube's hopping.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = nav_done;
    if !data(cx.mob()).is_some_and(|sulfur| sulfur.has_body) {
        slime::move_control_tick(cx, moves, jump);
    }
    true
}

/// `isFood`: `#minecraft:sulfur_cube_food`.
pub fn is_food(item: ItemId) -> bool {
    item_tagged(item, FOOD)
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base `Entity.thunderHit`.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: the victim's drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel` (it does not).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` (none).
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

/// `canStandOnFluid(fluid)`.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`'s damage at the tail of `aiStep`.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `setTarget` once the target changed.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `remove`, before the record leaves (the split is the cubes' shared one).
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: `None` keeps the shared rule (persistence is
/// `requiresCustomPersistence`: a body item or a bucket).
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    None
}
