//! The goat's own brain behaviors (M11d GT): `PrepareRamNearestTarget` and `RamTarget`.
//!
//! `PrepareRamNearestTarget` looks for the closest visible entity the goat may ram, picks a
//! walkable start position at 4 to 7 blocks from it (the furthest walkable block of each
//! horizontal direction, the closest candidate with a reachable path) and walks there; once
//! there, after 20 ticks it writes the ram target and plays the prepare sound.
//!
//! `RamTarget` charges at the ram target; its first tick inside the goat's own box hurts the
//! first matching entity (a `mob_attack_no_aggro` hurt, so nothing retaliates) and finishes the ram, a `#minecraft:snaps_goat_horn` block in front
//! drops a horn instead, and a lost or reached target finishes it too. Finishing sets the ram
//! cooldown (600..6000, a screaming goat 100..300) from the level random `L`.

use plank_types::{BlockPos, Vec3};

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode};
use crate::entity::ai::brain::behaviors::{block_distance_manhattan, block_distance_sqr};
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::mob::kinds::goat;
use crate::entity::mob::species::Species;
use crate::entity::{EntityRef, players::PlayerChange};
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use plank_items::components::equippable::EquipmentSlot;

/// `PrepareRamNearestTarget.TIME_OUT_DURATION`.
pub const PREPARE_TIMEOUT: i32 = 160;
/// `RamTarget.TIME_OUT_DURATION`.
pub const RAM_TIMEOUT: i32 = 200;
/// `GoatAi.RAM_PREPARE_TIME`.
pub const RAM_PREPARE_TIME: i64 = 20;
/// `GoatAi.RAM_MIN_DISTANCE`.
pub const RAM_MIN_DISTANCE: i32 = 4;
/// `GoatAi.RAM_MAX_DISTANCE`.
pub const RAM_MAX_DISTANCE: i32 = 7;
/// `GoatAi.SPEED_MULTIPLIER_WHEN_PREPARING_TO_RAM`.
pub const PREPARE_SPEED: f32 = 1.25;
/// `GoatAi.SPEED_MULTIPLIER_WHEN_RAMMING`.
pub const RAM_SPEED: f32 = 3.0;

// =============================================================================================
// PrepareRamNearestTarget
// =============================================================================================

/// `PrepareRamNearestTarget.RamCandidate`.
#[derive(Debug, Clone, PartialEq)]
pub struct RamCandidate {
    /// The walkable start position.
    pub start_position: BlockPos,
    /// The target's block position when the candidate was chosen.
    pub target_position: BlockPos,
    /// The entity to ram.
    pub target: EntityRef,
}

/// `PrepareRamNearestTarget`: walks to a ramming start position, then writes the ram target.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrepareRamNearestTarget {
    /// `reachedRamPositionTimestamp`.
    pub reached_ram_position_timestamp: Option<i64>,
    /// `ramCandidate`.
    pub ram_candidate: Option<RamCandidate>,
}

impl PrepareRamNearestTarget {
    /// The node (the timeout 160).
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::PrepareRamNearestTarget(Self {
                reached_ram_position_timestamp: None,
                ram_candidate: None,
            }),
            PREPARE_TIMEOUT,
            PREPARE_TIMEOUT,
        )
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::LookTarget, MemoryStatus::Registered),
            (MemoryId::RamCooldownTicks, MemoryStatus::ValueAbsent),
            (
                MemoryId::NearestVisibleLivingEntities,
                MemoryStatus::ValuePresent,
            ),
            (MemoryId::RamTarget, MemoryStatus::ValueAbsent),
        ]
    }

    /// `checkExtraStartConditions`: always true.
    pub fn check_extra_start_conditions(
        &mut self,
        _cx: &mut AiCx<'_, '_>,
        _memories: &mut Memories,
    ) -> bool {
        true
    }

    /// `start`: the closest visible ram target, then a ram position for it.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        let found = find_ram_target(cx, memories);
        if let Some(facts) = found {
            self.choose_ram_position(cx, facts.entity);
        }
    }

    /// `canStillUse`: a candidate whose target is alive.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        _memories: &mut Memories,
        _time: i64,
    ) -> bool {
        let Some(target) = self
            .ram_candidate
            .as_ref()
            .map(|candidate| candidate.target)
        else {
            return false;
        };
        cx.mob.living(target).is_some_and(|facts| facts.alive)
    }

    /// `tick`: walk to the start, look at the target, and after 20 ticks there write the ram
    /// target and play the prepare sound.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let Some(candidate) = self.ram_candidate.clone() else {
            return;
        };
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Block(candidate.start_position),
                speed: PREPARE_SPEED,
                close_enough: 0,
            }),
        );
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(candidate.target, true)),
        );
        let target_position = cx
            .mob
            .living(candidate.target)
            .map(|facts| crate::entity::ai::goal::target::block_of(facts.pos));
        if target_position != Some(candidate.target_position) {
            cx.mob.entity_event(59);
            cx.nav.stop();
            self.choose_ram_position(cx, candidate.target);
            return;
        }
        if cx.mob.base().block_pos() != candidate.start_position {
            return;
        }
        cx.mob.entity_event(58);
        let reached = *self.reached_ram_position_timestamp.get_or_insert(time);
        if time - reached < RAM_PREPARE_TIME {
            return;
        }
        let edge = edge_of_block(candidate.start_position, candidate.target_position);
        memories.set(MemoryId::RamTarget, MemoryValue::Vec(edge));
        let screaming = is_screaming(cx.mob);
        let sound_name = if screaming {
            "minecraft:entity.goat.screaming.prepare_ram"
        } else {
            "minecraft:entity.goat.prepare_ram"
        };
        if let Some(sound) = crate::blocks::sign::sound_id(sound_name) {
            let pitch = crate::entity::mob::sounds::voice_pitch(cx.mob);
            cx.mob.sound(sound, 1.0, pitch);
        }
        self.ram_candidate = None;
    }

    /// `stop`: without a ram target, the head-raising event and the cooldown on fail.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        if !memories.has(MemoryId::RamTarget) {
            cx.mob.entity_event(59);
            let cooldown = ram_cooldown(cx.mob);
            memories.set(MemoryId::RamCooldownTicks, MemoryValue::Int(cooldown));
        }
    }

    /// `chooseRamPosition`: the reached timestamp is forgotten and a new candidate is sought.
    fn choose_ram_position(&mut self, cx: &mut AiCx<'_, '_>, target: EntityRef) {
        self.reached_ram_position_timestamp = None;
        let Some(facts) = cx.mob.living(target) else {
            self.ram_candidate = None;
            return;
        };
        let target_position = crate::entity::ai::goal::target::block_of(facts.pos);
        self.ram_candidate =
            Self::calculate_ramming_start_position(cx, target_position).map(|start_position| {
                RamCandidate {
                    start_position,
                    target_position,
                    target,
                }
            });
    }

    /// `calculateRammingStartPosition`: the furthest walkable block of each horizontal
    /// direction (up to 7), kept when at least 4 away (manhattan), sorted by distance to the
    /// goat, the first with a reachable path.
    fn calculate_ramming_start_position(
        cx: &mut AiCx<'_, '_>,
        target_position: BlockPos,
    ) -> Option<BlockPos> {
        if !is_walkable_block(cx, target_position) {
            return None;
        }
        let mut possible = Vec::new();
        // `Direction.Plane.HORIZONTAL`: north, south, west, east.
        for (dx, dz) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
            let mut pos = target_position;
            for _ in 0..RAM_MAX_DISTANCE {
                let next = BlockPos::new(pos.x + dx, pos.y, pos.z + dz);
                if !is_walkable_block(cx, next) {
                    break;
                }
                pos = next;
            }
            if block_distance_manhattan(pos, target_position) >= RAM_MIN_DISTANCE {
                possible.push(pos);
            }
        }
        let body = cx.mob.base().block_pos();
        possible
            .sort_by(|a, b| block_distance_sqr(body, *a).total_cmp(&block_distance_sqr(body, *b)));
        possible.into_iter().find(|&pos| {
            cx.nav
                .create_path_to_pos(cx.mob, pos, 0)
                .is_some_and(|path| path.reached)
        })
    }
}

/// `PrepareRamNearestTarget.isWalkableBlock`: a stable destination with no pathfinding malus.
fn is_walkable_block(cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
    if !cx.nav.is_stable_destination(cx.mob, pos) {
        return false;
    }
    let body = cx.mob.base().block_pos();
    let path_type = crate::entity::ai::random_pos::static_path_type(&mut *cx.mob.world, body, pos);
    cx.nav.malus(path_type) == 0.0
}

/// `getEdgeOfBlock(startRamPos, targetPos)`: the bottom centre of the target block moved half
/// a block towards the start on each horizontal axis with a sign.
fn edge_of_block(start: BlockPos, target: BlockPos) -> Vec3 {
    let sign = |delta: i32| f64::from(delta.signum());
    let x_offset = 0.5 * sign(target.x - start.x);
    let z_offset = 0.5 * sign(target.z - start.z);
    Vec3::new(
        f64::from(target.x) + 0.5 + x_offset,
        f64::from(target.y),
        f64::from(target.z) + 0.5 + z_offset,
    )
}

/// The closest visible living entity the goat may ram.
fn find_ram_target(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> Option<crate::entity::ai::LivingFacts> {
    let mob_griefing = cx.mob.rules().mob_griefing;
    let difficulty = cx.mob.environment().difficulty;
    let me = EntityRef::Stored(cx.mob.id);
    memories.find_visible(cx, &mut |facts| {
        facts.entity != me
            && crate::entity::types::type_name(facts.type_id) != Some("minecraft:goat")
            && (mob_griefing
                || crate::entity::types::type_name(facts.type_id) != Some("minecraft:armor_stand"))
            && crate::entity::ai::targeting::can_attack_on(difficulty, facts)
    })
}

// =============================================================================================
// RamTarget
// =============================================================================================

/// `RamTarget`: the charge at the ram target.
#[derive(Debug, Clone, PartialEq)]
pub struct RamTarget {
    /// `ramDirection`: from the goat's block to the ram target, horizontal and normalized.
    pub ram_direction: Vec3,
}

impl Default for RamTarget {
    fn default() -> Self {
        Self {
            ram_direction: Vec3::ZERO,
        }
    }
}

impl RamTarget {
    /// The node (the timeout 200).
    pub const fn node() -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::RamTarget(Self {
                ram_direction: Vec3::ZERO,
            }),
            RAM_TIMEOUT,
            RAM_TIMEOUT,
        )
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::RamCooldownTicks, MemoryStatus::ValueAbsent),
            (MemoryId::RamTarget, MemoryStatus::ValuePresent),
        ]
    }

    /// `checkExtraStartConditions`: the ram target is set.
    pub fn check_extra_start_conditions(
        &mut self,
        _cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        memories.has(MemoryId::RamTarget)
    }

    /// `canStillUse`: the ram target is still set.
    pub fn can_still_use(
        &mut self,
        _cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _time: i64,
    ) -> bool {
        memories.has(MemoryId::RamTarget)
    }

    /// `start`: the direction away from the ram target, and a walk target at it.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        let Some(MemoryValue::Vec(ram_target)) = memories.get(MemoryId::RamTarget) else {
            return;
        };
        let ram_target = *ram_target;
        let cur = cx.mob.base().block_pos();
        self.ram_direction = normalize(Vec3::new(
            f64::from(cur.x) - ram_target.x,
            0.0,
            f64::from(cur.z) - ram_target.z,
        ));
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Point(ram_target),
                speed: RAM_SPEED,
                close_enough: 0,
            }),
        );
    }

    /// `tick`: a target in the goat's box is hit, a horn-breaking block drops a horn, a lost
    /// or reached target finishes.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        if let Some(target) = nearby_ram_target(cx) {
            hit_target(cx, target, self.ram_direction);
            finish_ram(cx, memories);
            let screaming = is_screaming(cx.mob);
            let sound_name = if screaming {
                "minecraft:entity.goat.screaming.ram_impact"
            } else {
                "minecraft:entity.goat.ram_impact"
            };
            if let Some(sound) = crate::blocks::sign::sound_id(sound_name) {
                cx.mob.sound(sound, 1.0, 1.0);
            }
            return;
        }
        if has_rammed_horn_breaking_block(cx) {
            if let Some(sound) = crate::blocks::sign::sound_id("minecraft:entity.goat.ram_impact") {
                cx.mob.sound(sound, 1.0, 1.0);
            }
            if goat::drop_horn(cx.mob)
                && let Some(sound) =
                    crate::blocks::sign::sound_id("minecraft:entity.goat.horn_break")
            {
                cx.mob.sound(sound, 1.0, 1.0);
            }
            finish_ram(cx, memories);
            return;
        }
        let walk_target = crate::entity::ai::brain::behaviors::walk_target(memories);
        let ram_target = match memories.get(MemoryId::RamTarget) {
            Some(MemoryValue::Vec(target)) => Some(*target),
            _ => None,
        };
        let lost = match (walk_target, ram_target) {
            (Some(walk), Some(ram)) => crate::entity::ai::brain::behaviors::closer_than(
                crate::entity::ai::brain::behaviors::tracker_position(cx.mob, &walk.target)
                    .unwrap_or(Vec3::ZERO),
                ram,
                0.25,
            ),
            _ => true,
        };
        if lost {
            finish_ram(cx, memories);
        }
    }

    /// `stop`: nothing (vanilla does not override it).
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>, _memories: &mut Memories, _time: i64) {}
}

/// `finishRam`: the head-raising event, the cooldown from `L`, the ram target erased.
fn finish_ram(cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    cx.mob.entity_event(59);
    let cooldown = ram_cooldown(cx.mob);
    memories.set(MemoryId::RamCooldownTicks, MemoryValue::Int(cooldown));
    memories.erase(MemoryId::RamTarget);
}

/// `getTimeBetweenRams.sample(L)`: the screaming goat's shorter range.
fn ram_cooldown(mob: &mut crate::entity::mob::MobCtx<'_>) -> i32 {
    let (min, max) = if is_screaming(mob) {
        goat::TIME_BETWEEN_RAMS_SCREAMER
    } else {
        goat::TIME_BETWEEN_RAMS
    };
    mob.l().next_int_between_inclusive(min, max)
}

/// Whether the goat is screaming.
fn is_screaming(mob: &crate::entity::mob::MobCtx<'_>) -> bool {
    matches!(&mob.mob().species, Species::Goat(data) if data.screaming)
}

/// The first living entity in the goat's own box that matches the ram conditions.
fn nearby_ram_target(cx: &mut AiCx<'_, '_>) -> Option<EntityRef> {
    let mob_griefing = cx.mob.rules().mob_griefing;
    let difficulty = cx.mob.environment().difficulty;
    let me = EntityRef::Stored(cx.mob.id);
    let area = cx.mob.base().bounding_box();
    cx.mob
        .living_in(&area, &mut |facts| {
            facts.entity != me
                && crate::entity::types::type_name(facts.type_id) != Some("minecraft:goat")
                && (mob_griefing
                    || crate::entity::types::type_name(facts.type_id)
                        != Some("minecraft:armor_stand"))
                && crate::entity::ai::targeting::can_attack_on(difficulty, facts)
        })
        .into_iter()
        .next()
        .map(|facts| facts.entity)
}

/// `RamTarget`'s hit: the attack damage hurt with the no-aggro mob attack and its
/// post-attack effects, then the ram knockback.
fn hit_target(cx: &mut AiCx<'_, '_>, target: EntityRef, direction: Vec3) {
    let me = EntityRef::Stored(cx.mob.id);
    let source_of = |kind: &str| {
        let mut source = DamageSource::of(kind);
        source.direct = Some(me);
        source.causing = Some(me);
        source
    };
    let source = source_of("minecraft:mob_attack_no_aggro");
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    let damage = cx.mob.attribute("minecraft:attack_damage") as f32;
    if cx.mob.hurt(target, &source, damage).hurt {
        let weapon = cx.mob.mob().mob.equipment.get(EquipmentSlot::Mainhand);
        let weapon = weapon.clone();
        crate::entity::mob::attack::post_attack(cx.mob, target, &weapon, &source);
    }
    // `speedFactor = clamp(getSpeed() × 1.65, 0.2, 3) + 0.25 × (speed − slowness)`.
    let speed = cx.mob.mob().mob.body.speed;
    let speed_level =
        crate::entity::mob::tick::effect_amplifier(&cx.mob.mob().living, "minecraft:speed")
            .map_or(0, |amplifier| amplifier + 1);
    let slow_level =
        crate::entity::mob::tick::effect_amplifier(&cx.mob.mob().living, "minecraft:slowness")
            .map_or(0, |amplifier| amplifier + 1);
    #[allow(clippy::cast_precision_loss, reason = "small effect levels")]
    let boost = 0.25 * (speed_level - slow_level) as f32;
    let factor = (speed * 1.65).clamp(0.2, 3.0) + boost;
    let force = if cx.mob.mob().is_baby() { 1.0 } else { 2.5 };
    // A victim that blocks a plain mob attack is pushed half as far.
    let blocked = match target {
        EntityRef::Player(player) => cx.mob.players.apply_item_blocking(
            &mut *cx.mob.world,
            player,
            &source_of("minecraft:mob_attack"),
            damage,
        ),
        EntityRef::Stored(_) => 0.0,
    };
    let blocking = if blocked > 0.0 { 0.5 } else { 1.0 };
    let strength = f64::from(blocking * factor * force);
    knock_back(cx, target, strength, direction.x, direction.z);
}

/// `LivingEntity.knockback(strength, x, z)` of `target`.
fn knock_back(cx: &mut AiCx<'_, '_>, target: EntityRef, strength: f64, x: f64, z: f64) {
    use crate::living::knockback::apply_knockback;
    match target {
        EntityRef::Player(player) => {
            cx.mob.players.apply(
                &mut *cx.mob.world,
                player,
                PlayerChange::Knockback { strength, x, z },
            );
        }
        EntityRef::Stored(id) => {
            crate::entity::mob::living::with_living(&mut *cx.mob.world, id, |state, ctx| {
                apply_knockback(state, ctx, strength, x, z);
            });
        }
    }
}

/// `hasRammedHornBreakingBlock`: the block the horizontal motion faces, or the one above it,
/// is in `#minecraft:snaps_goat_horn`.
fn has_rammed_horn_breaking_block(cx: &mut AiCx<'_, '_>) -> bool {
    let motion = cx.mob.base().motion;
    let horizontal = normalize(Vec3::new(motion.x, 0.0, motion.z));
    let pos = cx.mob.base().pos;
    let facing = crate::entity::ai::brain::behaviors::containing(Vec3::new(
        pos.x + horizontal.x,
        pos.y,
        pos.z + horizontal.z,
    ));
    let above = BlockPos::new(facing.x, facing.y + 1, facing.z);
    let snaps = |pos: BlockPos| {
        crate::blocks::families::state::in_tag(cx.mob.world.state(pos), "minecraft:snaps_goat_horn")
    };
    snaps(facing) || snaps(above)
}

/// `Vec3.normalize` (zero stays zero).
fn normalize(v: Vec3) -> Vec3 {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < 1.0e-4 {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}
