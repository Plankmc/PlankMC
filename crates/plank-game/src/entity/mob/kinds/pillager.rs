//! `minecraft:pillager` (M11c1 IP): an illager with a crossbow, and Paper's patrol spawner.
//!
//! - **Goals** (insertion order): the raider goals ([`register_raider_goals`]: the long
//!   distance patrol and the raid goals), float 0, avoid creakings (8 blocks, 1.0 and 1.2) 1,
//!   hold ground 2 (hostile radius 10), the crossbow attack 3 (speed 1, radius 8), stroll 0.6
//!   8, look at players within 15 (always) 9, look at mobs within 15 10; targets: hurt by
//!   (ignoring raiders, alerting the others) 1, players (must see) 2, villagers 3, iron golems
//!   (must see) 3.
//! - **`finalizeSpawn`**: a crossbow in the main hand, the enchantment rolls (the main hand at
//!   `0.25 × multiplier` from the spawn-equipment provider, then `L.nextInt(300) == 0` for
//!   the pillager crossbow provider, Piercing I; the empty armour draws nothing), then the
//!   raider part (`illager::raider_finalize`) and `Mob`'s.
//! - **Inventory** (`Inventory`, 5 slots): saved as the list of its non-empty stacks; a loaded
//!   pillager may pick up loot. Without a raid it only picks up banners, which it equips like
//!   any mob (`Pillager.pickUpItem`), so the inventory never fills yet.
//! - **The shot**: `performRangedAttack` shoots the charged crossbow at power 1.6
//!   ([`crate::entity::mob::crossbow`]).
//! - **Spawning**: one per cluster (`getMaxSpawnClusterSize`); the rule is
//!   `checkPatrollingMonsterSpawnRules` ([`super::illager::patrolling_spawn_rule`]).
//!
//! **Paper's patrol spawner** ([`patrol_spawner_tick`], `PatrolSpawner` with Paper's default
//! `pillager-patrols` settings, [`crate::world::paper_defaults`]): with the spawn enemies flag
//! and `spawn_patrols` on and a player in the level, it draws the player `L.nextInt(players)`
//! every tick (before the delay, unlike vanilla), returns for a spectator, counts the level's
//! delay down, and when it is due adds `12000 + L.nextInt(1200)`; then the overworld day count
//! (the day time over 24000) must be at least 5 and the sky bright, `L.nextDouble() < 0.2`,
//! the player's feet more than 2 sections from a village (no draw on the refusal), a
//! position 24 to 47 blocks away on each axis (`24 + L.nextInt(24)`, the sign from
//! `L.nextBoolean()`, X then Z) with the chunks within 10 blocks loaded and
//! `gameplay/can_pillager_patrol_spawn` true there; then `ceil(effective difficulty) + 1`
//! members, each at the `MOTION_BLOCKING_NO_LEAVES` height, the first the leader (a refused
//! leader ends the patrol), each step moving by `L.nextInt(5) − L.nextInt(5)` on X then Z
//! ([`spawn_patrol_member`]). The delay lives in memory, as vanilla's.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::{RaiderData, Species};
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::crossbow::CrossbowAttackGoal;
use crate::entity::ai::goal::look::LookAtPlayerGoal;
use crate::entity::ai::goal::movement::{AvoidEntityGoal, FloatGoal, RandomStrollGoal};
use crate::entity::ai::goal::raider::{RaiderGoal, register_raider_goals};
use crate::entity::ai::goal::target::{EntityClass, HurtByTargetGoal, NearestAttackableTargetGoal};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::SynchedData;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::difficulty::DifficultyInstance;
use crate::world::paper_defaults::{
    PATROL_SPAWN_CHANCE, PATROL_SPAWN_DELAY_RANDOM, PATROL_SPAWN_DELAY_TICKS, PATROL_START_DAY,
};
use crate::world::{BlockWorld, PlayerFacts};

/// `INVENTORY_SIZE`.
pub const INVENTORY_SIZE: usize = 5;

/// `Pillager`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PillagerData {
    /// The `PatrollingMonster` and `Raider` fields.
    pub raider: RaiderData,
    /// `inventory`: the non-empty stacks, at most [`INVENTORY_SIZE`].
    pub inventory: Vec<ItemStack>,
}

impl PillagerData {
    /// `readAdditionalSaveData`: the raider fields, then `Inventory` (each stack added in
    /// order; `setCanPickUpLoot(true)` is the codec's, `entity::mob::nbt`).
    pub fn load(&mut self, nbt: &Compound) {
        self.raider.load(nbt);
        self.inventory.clear();
        for tag in nbt.list("Inventory").unwrap_or(&[]) {
            if let Tag::Compound(stored) = tag
                && let Ok(stack) = ItemStack::from_nbt(stored)
                && !stack.is_empty()
                && self.inventory.len() < INVENTORY_SIZE
            {
                self.inventory.push(stack);
            }
        }
    }

    /// `addAdditionalSaveData`: the raider fields, then `Inventory`.
    pub fn save(&self, out: &mut Compound) {
        self.raider.save(out);
        let list = self
            .inventory
            .iter()
            .filter_map(|stack| stack.to_nbt().ok().map(Tag::Compound))
            .collect();
        out.insert("Inventory", Tag::List(list));
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["Inventory"];

/// `registerGoals` (see the module documentation).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    register_raider_goals(ai);
    register_illager_goals(ai);
    hold_ground(ai, 2);
    let goals = &mut ai.goals;
    goals.add(3, GoalKind::CrossbowAttack(CrossbowAttackGoal::new(1.0)));
    goals.add(8, GoalKind::RandomStroll(RandomStrollGoal::new(0.6)));
    goals.add(
        9,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::with(
            EntityClass::Player,
            15.0,
            1.0,
            false,
        )),
    );
    goals.add(
        10,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Mob, 15.0)),
    );
    register_illager_targets(ai, false);
}

/// The float 0 and avoid-creakings 1 goals the pillager and the vindicator share.
pub(crate) fn register_illager_goals(ai: &mut MobAi) {
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    let creaking = crate::entity::types::type_id("minecraft:creaking").unwrap_or(i32::MIN);
    goals.add(
        1,
        GoalKind::AvoidEntity(AvoidEntityGoal::new(
            EntityClass::Exact(creaking),
            8.0,
            1.0,
            1.2,
        )),
    );
}

/// The hold-ground goal at `priority`.
pub(crate) fn hold_ground(ai: &mut MobAi, priority: i32) {
    ai.goals
        .add(priority, GoalKind::Raider(RaiderGoal::HoldGroundAttack));
}

/// The illagers' targets: hurt by (ignoring raiders, alerting the others) 1, players (must
/// see) 2, villagers (must see when `villagers_must_see`) 3, iron golems (must see) 3.
pub(crate) fn register_illager_targets(ai: &mut MobAi, villagers_must_see: bool) {
    let targets = &mut ai.targets;
    targets.add(
        1,
        GoalKind::HurtByTarget(
            HurtByTargetGoal::new(vec![EntityClass::Raider]).alert_others(Vec::new()),
        ),
    );
    targets.add(
        2,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::Player,
            true,
        )),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::AbstractVillager,
            villagers_must_see,
        )),
    );
    targets.add(
        3,
        GoalKind::NearestAttackableTarget(NearestAttackableTargetGoal::simple(
            EntityClass::IronGolem,
            true,
        )),
    );
}

/// The constructor's species draws from `E` after the goals (none).
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn` (see the module documentation).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (group, pos, yaw);
    fin.equip(
        EquipmentSlot::Mainhand,
        crate::entity::mob::crossbow::CROSSBOW,
    );
    // `Pillager.enchantSpawnedWeapon`: the shared spawn roll on the weapon first, then
    // the 1-in-300 crossbow provider (Piercing I), drawn after the weapon roll's
    // provider draws; then the armour slots at 0.5.
    fin.enchant_spawned_equipment(EquipmentSlot::Mainhand, 0.25);
    if fin.l().next_int_bounded(300) == 0 {
        let mut stack = fin.mob.mob.equipment.get(EquipmentSlot::Mainhand).clone();
        if stack.item().name() == crate::entity::mob::crossbow::CROSSBOW {
            let multiplier = fin.difficulty.special_multiplier();
            crate::enchant::provider::apply_with_difficulty(
                &mut stack,
                "minecraft:pillager_spawn_crossbow",
                fin.l(),
                multiplier,
            );
            fin.mob.mob.equipment.set(EquipmentSlot::Mainhand, stack);
        }
    }
    for slot in [
        EquipmentSlot::Feet,
        EquipmentSlot::Legs,
        EquipmentSlot::Chest,
        EquipmentSlot::Head,
    ] {
        fin.enchant_spawned_equipment(slot, 0.5);
    }
    super::illager::raider_finalize(fin, true);
    fin.mob_part();
}

/// The synched values the record decides (the charging flag is the crossbow helper's).
pub fn sync_data(type_id: i32, data: &PillagerData, synched: &mut SynchedData) {
    let _ = (type_id, data, synched);
}

/// `checkPatrollingMonsterSpawnRules`.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    pos: BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = l;
    super::illager::patrolling_spawn_rule(world, type_id, reason, pos)
}

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`: `Raider.updateNoActionTime`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    super::illager::raider_ai_step(cx);
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `tick` before the living tick: `true` when the mob left the level.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let _ = cx;
    false
}

/// The species part of `tick` after the living tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` before the living one: `Some` answers the hurt.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = (world, id, source, amount);
    None
}

/// `mobInteract`.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let _ = (cx, player, hand);
    InteractionResult::Pass
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    MobSoundSet {
        ambient: sound_id("minecraft:entity.pillager.ambient"),
        hurt: sound_id("minecraft:entity.pillager.hurt"),
        death: sound_id("minecraft:entity.pillager.death"),
        step: None,
    }
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`: `performCrossbowAttack(this, 1.6F)` at its target.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (target, power);
    let target = cx.mob.target();
    crate::entity::mob::crossbow::perform_crossbow_attack(
        cx.mob,
        target,
        crate::entity::mob::crossbow::MOB_CROSSBOW_POWER,
    );
}

/// The species' own move control: whether it ran instead of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`: `AbstractIllager`'s.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    super::illager::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`: a crossbow.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    stack.item().name() == "minecraft:crossbow"
}

/// `thunderHit`: the base `Entity.thunderHit`.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` of the stored mob `id`; the landing with a fall it made.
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

/// The kind's part of `remove`, before the record leaves.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: `None` keeps the shared rule (the patrol rule reads the distance:
/// [`super::illager::patrolling_stays`]).
pub fn remove_when_far_away(species: &Species, named: bool) -> Option<bool> {
    let _ = (species, named);
    None
}

/// Whether a pillager picks up `stack` without a raid (`Pillager.pickUpItem`): a banner only.
pub fn picks_up(stack: &ItemStack) -> bool {
    let name = stack.item().name();
    name.ends_with("_banner") && !name.ends_with("_wall_banner")
}

// =============================================================================================
// Paper's patrol spawner
// =============================================================================================

/// `PatrolSpawner.tick(level, spawnEnemies)` with Paper's settings and the level's delay in
/// `next_tick` (see the module documentation): the members it spawned.
pub fn patrol_spawner_tick(
    world: &mut dyn BlockWorld,
    players: &[PlayerFacts],
    next_tick: &mut i32,
    spawn_enemies: bool,
) -> i32 {
    if !spawn_enemies || !world.context_ref().rules.spawn_patrols || players.is_empty() {
        return 0;
    }
    let count = i32::try_from(players.len()).unwrap_or(i32::MAX);
    let pick = world.context().random.next_int_bounded(count);
    let Some(player) = usize::try_from(pick).ok().and_then(|i| players.get(i)) else {
        return 0;
    };
    if player.spectator {
        return 0;
    }
    *next_tick -= 1;
    if *next_tick > 0 {
        return 0;
    }
    let environment = world.context_ref().environment;
    let day_count = environment.day_time.div_euclid(24_000);
    let delay = world
        .context()
        .random
        .next_int_bounded(PATROL_SPAWN_DELAY_RANDOM);
    *next_tick += PATROL_SPAWN_DELAY_TICKS + delay;
    let fixed_time = matches!(
        environment.dimension,
        "minecraft:the_nether" | "minecraft:the_end"
    );
    if day_count < PATROL_START_DAY || fixed_time || environment.sky_darken >= 4 {
        return 0;
    }
    if world.context().random.next_double() >= PATROL_SPAWN_CHANCE {
        return 0;
    }
    #[allow(clippy::cast_possible_truncation, reason = "a block coordinate")]
    let feet = BlockPos::new(
        player.feet.x.floor() as i32,
        player.feet.y.floor() as i32,
        player.feet.z.floor() as i32,
    );
    // `isCloseToVillage(pos, 2)`: the attempt ends here, its delay already spent.
    if world.poi_sections_to_village(feet.section()) <= 2 {
        return 0;
    }
    let mut offset = || {
        let random = &mut world.context().random;
        let distance = 24 + random.next_int_bounded(24);
        if random.next(1) != 0 {
            -distance
        } else {
            distance
        }
    };
    let dx = offset();
    let dz = offset();
    let mut spawn = BlockPos::new(feet.x + dx, feet.y, feet.z + dz);
    if !has_chunks_at(world.as_dyn(), spawn, 10)
        || !crate::environment::attributes::can_pillager_patrol_spawn(world.as_dyn(), spawn)
    {
        return 0;
    }
    let effective = DifficultyInstance::at(world.as_dyn(), spawn).effective_difficulty();
    #[allow(clippy::cast_possible_truncation, reason = "a small difficulty")]
    let group = f64::from(effective).ceil() as i32 + 1;
    let mut spawned = 0;
    for i in 0..group {
        let y = crate::entity::ai::goal::patrol::motion_blocking_no_leaves(
            world.as_dyn(),
            spawn.x,
            spawn.z,
        );
        spawn = BlockPos::new(spawn.x, y, spawn.z);
        if spawn_patrol_member(world, spawn, i == 0) {
            spawned += 1;
        } else if i == 0 {
            break;
        }
        let random = &mut world.context().random;
        let x = spawn.x + random.next_int_bounded(5) - random.next_int_bounded(5);
        let z = spawn.z + random.next_int_bounded(5) - random.next_int_bounded(5);
        spawn = BlockPos::new(x, spawn.y, z);
    }
    spawned
}

/// `level.hasChunksAt(x − r, z − r, x + r, z + r)`: every chunk of the square is loaded.
fn has_chunks_at(world: &dyn BlockWorld, center: BlockPos, radius: i32) -> bool {
    for cx in (center.x - radius) >> 4..=(center.x + radius) >> 4 {
        for cz in (center.z - radius) >> 4..=(center.z + radius) >> 4 {
            if world.chunk_at(ChunkPos::new(cx, cz)).is_none() {
                return false;
            }
        }
    }
    true
}

/// `PatrolSpawner.spawnPatrolMember(level, pos, L, leader)`: an empty spawn block and the
/// pillager's rule at `pos`, then a pillager created (its constructor draws from `E`) at the
/// origin; a leader is made the patrol leader and picks its patrol target from there
/// (`findPatrolTarget`, two `E` draws); then it moves to the block corner of `pos`, is
/// finalized with the reason `PATROL` at the local difficulty of `pos` and added. Whether it
/// was created (a cancelled add still counts, as in vanilla).
pub fn spawn_patrol_member(world: &mut dyn BlockWorld, pos: BlockPos, leader: bool) -> bool {
    let Some(type_id) = crate::entity::types::type_id("minecraft:pillager") else {
        return false;
    };
    if !super::zombie::valid_empty(world.as_dyn(), pos)
        || !super::illager::patrolling_spawn_rule(world.as_dyn(), type_id, SpawnReason::Patrol, pos)
    {
        return false;
    }
    if crate::entity::mob::spawn::refused_in_peaceful(world.as_dyn(), type_id) {
        return false;
    }
    let mut entity = crate::entity::mob::spawn::create(world, type_id, Vec3::ZERO);
    if leader {
        let origin = entity.base.block_pos();
        let target = crate::entity::ai::goal::patrol::find_patrol_target(
            origin,
            &mut world.context().entity_random,
        );
        if let EntityKind::Mob(mob) = &mut entity.kind
            && let Some(raider) = mob.species.raider_mut()
        {
            raider.patrol_leader = true;
            raider.patrol_target = Some(target);
            raider.patrolling = true;
        }
    }
    entity.base.pos = Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let difficulty = DifficultyInstance::at(world.as_dyn(), pos);
    crate::entity::mob::spawn::finalize_with(
        world,
        &mut entity,
        SpawnReason::Patrol,
        &mut SpawnGroupData::default(),
        difficulty,
    );
    let _ = crate::entity::mob::spawn::add_mob(world, entity, SpawnReason::Patrol);
    true
}

#[cfg(test)]
mod tests {
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::{ItemId, ItemStack};
    use plank_types::Vec3;

    use crate::entity::EntityKind;
    use crate::entity::mob::spawn::{SpawnGroupData, create, finalize_with};
    use crate::hooks::SpawnReason;
    use crate::loot::random::{LegacyRandom, RandomSource};
    use crate::world::difficulty::DifficultyInstance;
    use crate::world::memory::MemoryWorld;
    use crate::world::{BlockWorld, PlayerFacts};
    use plank_types::BlockPos;

    use super::patrol_spawner_tick;

    /// The main-hand crossbow of a pillager finalized on hard (special multiplier 1)
    /// from a level random seeded with `seed`.
    fn finalized_crossbow(seed: i64) -> ItemStack {
        let mut world = MemoryWorld::new();
        world.seed_randoms(0, seed, 0);
        let type_id = crate::entity::types::type_id("minecraft:pillager").unwrap();
        let mut entity = create(&mut world, type_id, Vec3::new(0.5, 64.0, 0.5));
        finalize_with(
            &mut world,
            &mut entity,
            SpawnReason::Natural,
            &mut SpawnGroupData::default(),
            DifficultyInstance::new(3, 3_600_000, 3_600_000, 1.0),
        );
        match &entity.kind {
            EntityKind::Mob(mob) => mob.mob.equipment.get(EquipmentSlot::Mainhand).clone(),
            _ => unreachable!(),
        }
    }

    fn enchanted(stack: &ItemStack) -> bool {
        !crate::enchant::item_enchantments(stack).is_empty()
    }

    /// `Mob.enchantSpawnedEquipment` on the main hand: with the multiplier at 1 a
    /// pillager's crossbow is enchanted from the spawn-equipment provider about a
    /// quarter of the time (0.25), not never.
    #[test]
    fn spawn_crossbow_enchants_at_the_quarter_rate() {
        let seeds = 400;
        // Strided seeds: consecutive Java seeds start their streams within a hair of
        // each other, so the first float would barely move.
        let hits = (0..seeds)
            .filter(|&i| enchanted(&finalized_crossbow(i * 7_919)))
            .count();
        assert!(
            (60..=140).contains(&hits),
            "about 0.25 of {seeds} crossbows enchanted, got {hits}"
        );
    }

    /// `Pillager.enchantSpawnedWeapon` after the spawn-equipment roll: `nextInt(300)`
    /// (drawn after that roll's provider draws) applies the single Piercing provider.
    /// The seed is found by replaying the official draw order on a twin random, with
    /// the main-hand roll missing so only the 1-in-300 provider can enchant.
    #[test]
    fn spawn_crossbow_piercing_roll_follows_the_spawn_roll() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let piercing =
            plank_items::registry::id_of("minecraft:enchantment", "minecraft:piercing").unwrap();
        let mut seed = None;
        for candidate in 0..200_000 {
            let mut twin = LegacyRandom::new(candidate).with_float_double();
            if twin.next_float() < 0.25 {
                // The spawn-equipment provider would draw here; skip those seeds.
                continue;
            }
            if twin.next_int_bounded(300) == 0 {
                seed = Some(candidate);
                break;
            }
        }
        let seed = seed.expect("a seed whose 1-in-300 roll hits");
        let crossbow = finalized_crossbow(seed);
        let level = crate::enchant::item_enchantments(&crossbow)
            .into_iter()
            .find(|(enchantment, _)| enchantment.id == piercing)
            .map(|(_, level)| level);
        assert_eq!(
            level,
            Some(1),
            "seed {seed} gives Piercing I from the provider"
        );
        assert_eq!(
            crossbow.item(),
            ItemId::from_name("minecraft:crossbow").unwrap()
        );
    }

    /// A lit flat floor on day 5 with a village bell `sections` sections east of the player,
    /// and a level seed whose patrol roll hits: the members spawned and whether no draw
    /// followed the roll.
    fn patrol_next_to_a_village(sections: i32) -> (i32, bool) {
        use crate::village::poi::PoiKind;
        use crate::world::paper_defaults::{PATROL_SPAWN_CHANCE, PATROL_SPAWN_DELAY_RANDOM};

        let mut world = MemoryWorld::new();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in -70..=70 {
            for z in -70..=70 {
                world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        world.fill_biome(crate::environment::climate::biome_id("minecraft:plains").unwrap());
        world.fill_sky_light(15);
        let environment = &mut world.context().environment;
        environment.difficulty = 2;
        environment.day_time = 5 * 24_000 + 6000;
        environment.sky_darken = 0;
        let player = PlayerFacts::standing(1, Vec3::new(0.5, 64.0, 0.5));
        world.add_player(player);
        let bell = BlockPos::new(sections * 16 + 8, 64, 0);
        world.poi_mut().add(bell, PoiKind::Meeting);
        assert!(
            world
                .poi_mut()
                .take(|kind| kind == PoiKind::Meeting, |_, _| true, bell, 2, 0)
                .is_some()
        );
        let roll = |seed| {
            let mut twin = LegacyRandom::new(seed).with_float_double();
            twin.next_int_bounded(1);
            twin.next_int_bounded(PATROL_SPAWN_DELAY_RANDOM);
            let hit = twin.next_double() < PATROL_SPAWN_CHANCE;
            (hit, twin)
        };
        let seed = (0..1000).find(|&s| roll(s).0).expect("a seed that hits");
        world.context().random = LegacyRandom::new(seed).with_float_double();
        let mut next_tick = 1;
        let spawned = patrol_spawner_tick(&mut world, &[player], &mut next_tick, true);
        assert!(next_tick > 1000, "the delay restarted: {next_tick}");
        let (_, mut twin) = roll(seed);
        (
            spawned,
            world.context().random.next_long() == twin.next_long(),
        )
    }

    /// `PatrolSpawner.tick`: a player within 2 sections of a village is left alone, without
    /// a draw for the position; 3 sections away the patrol spawns.
    #[test]
    fn a_patrol_skips_a_player_near_a_village() {
        assert_eq!(patrol_next_to_a_village(2), (0, true));
        let (spawned, stopped) = patrol_next_to_a_village(3);
        assert!(spawned > 0 && !stopped, "{spawned} {stopped}");
    }
}

#[cfg(test)]
#[path = "ip_tests.rs"]
mod ip_tests;
