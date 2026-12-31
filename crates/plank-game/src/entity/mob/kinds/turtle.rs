//! `minecraft:turtle` (M11d TT): the kind's state, codec, synched values, goals, sounds,
//! spawn rule and move control.
//!
//! **Record** ([`TurtleData`]): `home_pos` (a block position, the egg's block after a hatch),
//! `travel_pos` (set by the travel goal, not saved), `has_egg` (saved), the synched
//! `laying_egg` flag with its `lay_egg_counter`, and `going_home` (not saved). The `Age` and
//! love fields live in the shared ageable state.
//!
//! **Saved keys**: `home_pos` (an int array) and `has_egg` (a boolean), in vanilla's order.
//!
//! **Synched values** ([`sync_data`]): `HAS_EGG` and `LAYING_EGG`, both booleans whose default
//! `false` stays unset.
//!
//! **Spawn** (`Hooks::finalize`): the home position becomes the mob's block position, then
//! the ageable and `Mob` parts. `check_spawn_rules` needs sand below, a Y below sea level + 4
//! and bright enough light.
//!
//! **Goals** ([`goals`]): the turtle's own panic, breed, lay-egg, go-to-water, go-home,
//! travel and stroll goals, plus the shared tempt and look goals.
//!
//! **Move control** (`Hooks::move_control_tick`): [`move_control`], the slowed land walk and
//! the buoyant swim.
//!
//! **Growth**: an adult's `ageBoundaryReached` ([`age_boundary_reached`], called by the age
//! setter when the baby boundary is crossed) drops the `turtle_grow` gift loot (a scute) when
//! the world allows mob drops.
//!
//! Known differences: `travelInWater`'s sinking tweak, the Paper `TurtleGoHomeEvent`,
//! `TurtleStartDiggingEvent` and `TurtleLayEggEvent` (not in this repo's hook table), the
//! turtle navigation's `isStableDestination` override, the ambient interval 200 and the
//! land ambient variant (a shared sound table), and a missing `home_pos` key on load
//! (vanilla falls back to the mob's position; the species codec has no position).
use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use super::d1;
pub mod goals;
use crate::entity::ai::control::{MoveControl, MoveOperation, rotlerp};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;
use crate::world::game_event::GameEvent;

/// The sea level offset of the turtle spawn rule (`getSeaLevel() + 4`).
const SPAWN_SEA_LEVEL_MARGIN: i32 = 4;
/// The baby scale (`BABY_SCALE`).
pub const BABY_SCALE: f32 = 0.3;

/// `Turtle`'s fields.
#[allow(clippy::struct_excessive_bools, reason = "independent vanilla flags")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurtleData {
    /// `homePos`: where the turtle returns to lay its egg.
    pub home_pos: BlockPos,
    /// `travelPos`: the travel goal's target (not saved).
    pub travel_pos: Option<BlockPos>,
    /// `hasEgg`: the synched `HAS_EGG`.
    pub has_egg: bool,
    /// The synched `LAYING_EGG`.
    pub laying_egg: bool,
    /// `layEggCounter`.
    pub lay_egg_counter: i32,
    /// `goingHome` (not saved).
    pub going_home: bool,
}

impl Default for TurtleData {
    fn default() -> Self {
        Self {
            home_pos: BlockPos::new(0, 0, 0),
            travel_pos: None,
            has_egg: false,
            laying_egg: false,
            lay_egg_counter: 0,
            going_home: false,
        }
    }
}

impl TurtleData {
    /// `readAdditionalSaveData`: `home_pos` (a block position) then `has_egg`.
    pub fn load(&mut self, nbt: &plank_nbt::Compound) {
        if let Some(pos) = nbt.get("home_pos").and_then(crate::entity::nbt::block_pos) {
            self.home_pos = pos;
        }
        self.has_egg = nbt.boolean("has_egg").unwrap_or(false);
    }

    /// `addAdditionalSaveData`: `home_pos` then `has_egg`.
    pub fn save(&self, out: &mut plank_nbt::Compound) {
        out.insert(
            "home_pos",
            plank_nbt::Tag::IntArray(vec![self.home_pos.x, self.home_pos.y, self.home_pos.z]),
        );
        out.insert("has_egg", self.has_egg);
    }

    /// `setLayingEgg(on)`: the counter restarts at 1.
    pub fn set_laying_egg(&mut self, on: bool) {
        self.lay_egg_counter = i32::from(on);
        self.laying_egg = on;
    }

    /// `setHasEgg(on)`.
    pub fn set_has_egg(&mut self, on: bool) {
        self.has_egg = on;
    }
}

/// `Turtle`'s hooks: TT overrides only the hooks it implements.
pub struct Hooks;

impl d1::Hooks for Hooks {
    fn experience_reward(&self, cx: &mut crate::entity::mob::MobCtx<'_>) -> i32 {
        super::super::drops::base_experience_reward(cx)
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        throw_up_sand(cx);
    }

    // `Turtle.thunderHit`: lethal damage, without the base's fire.
    fn thunder_hit(&self, cx: &mut MobCtx<'_>, _bolt: i32) -> ThunderOutcome {
        let source = DamageSource::of("minecraft:lightning_bolt");
        crate::world::explosion::hurt_stored(cx.world, cx.id, &source, f32::MAX);
        ThunderOutcome::Handled
    }

    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        super::super::kinds::turtle::goals::register_goals(ai, type_id);
    }

    fn constructor_draws(
        &self,
        ai: &mut crate::entity::ai::MobAi,
        _e: &mut crate::util::java_random::JavaRandom,
    ) {
        use crate::entity::ai::path::types::PathType;
        ai.navigation.set_malus(PathType::Water, 0.0);
        ai.navigation.set_malus(PathType::DoorIronClosed, -1.0);
        ai.navigation.set_malus(PathType::DoorWoodClosed, -1.0);
        ai.navigation.set_malus(PathType::DoorOpen, -1.0);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: Vec3,
        _yaw: f32,
    ) {
        let block = crate::entity::ai::goal::target::block_of(pos);
        if let super::super::species::Species::Turtle(turtle) = &mut fin.mob.species {
            turtle.home_pos = block;
        }
        fin.ageable(group);
        fin.mob_part();
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        _type_id: i32,
        _reason: crate::hooks::SpawnReason,
        pos: BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, pos)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn is_food(&self, item: plank_items::ItemId) -> bool {
        is_food(item)
    }

    fn get_breed_offspring(
        &self,
        _cx: &mut MobCtx<'_>,
        _partner: i32,
    ) -> super::super::breeding::BreedOffspring {
        // The turtle's breed goal sets `has_egg` on the mother instead of making a child.
        super::super::breeding::BreedOffspring::None
    }

    fn on_bred(&self, cx: &mut MobCtx<'_>, _partner: i32, _child: Option<i32>) {
        // Paper's `EntityFertilizeEggEvent` is asked by the breeding core before
        // any bookkeeping (a cancel stops the breeding there); reaching here the
        // mother takes the egg.
        set(cx, |turtle| turtle.set_has_egg(true));
    }

    fn move_control_tick(
        &self,
        cx: &mut MobCtx<'_>,
        moves: &mut MoveControl,
        _jump: &mut crate::entity::ai::control::JumpControl,
        nav_done: bool,
    ) -> bool {
        move_control(cx, moves, nav_done);
        true
    }
}

/// `Turtle.aiStep`: every fifth tick of laying on sand, the sand's break particles and an
/// entity action.
fn throw_up_sand(cx: &mut MobCtx<'_>) {
    if !on_digging_beat(cx) || !cx.is_alive() {
        return;
    }
    let pos = cx.base().block_pos();
    if !on_sand(cx.world.as_dyn(), pos) {
        return;
    }
    let sand = cx.world.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
    let silent = cx.base().silent;
    crate::world::destroy_particles_event(&mut *cx.world, silent, pos, sand);
    cx.game_event(GameEvent::ENTITY_ACTION);
}

/// Whether this tick is one of the laying turtle's digging beats, every fifth count.
fn on_digging_beat(cx: &mut MobCtx<'_>) -> bool {
    let super::super::species::Species::Turtle(turtle) = &cx.mob().species else {
        return false;
    };
    turtle.laying_egg && turtle.lay_egg_counter >= 1 && turtle.lay_egg_counter % 5 == 0
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["home_pos", "has_egg"];

/// Writes a turtle's synched values into `data`: `HAS_EGG` and `LAYING_EGG`, the default
/// `false` left unset.
pub fn sync_data(type_id: i32, turtle: &TurtleData, data: &mut SynchedData) {
    for (name, value) in [
        ("HAS_EGG", turtle.has_egg),
        ("LAYING_EGG", turtle.laying_egg),
    ] {
        let Some(slot) = index(type_id, name) else {
            continue;
        };
        if value {
            data.set(slot, DataValue::Boolean(true));
        } else {
            data.reset(slot);
        }
    }
}

/// `checkTurtleSpawnRules`: below sea level + 4, on sand and bright enough to spawn.
pub fn check_spawn_rules(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    pos.y < world.context_ref().environment.sea_level + SPAWN_SEA_LEVEL_MARGIN
        && crate::blocks::families::state::in_static_tag(world.state(below), "minecraft:sand")
        && crate::world::light::raw_brightness(world, pos, 0) > 8
}

/// `isFood`: `#minecraft:turtle_food`.
pub fn is_food(item: plank_items::ItemId) -> bool {
    plank_data::tags::static_tag("minecraft:item", "minecraft:turtle_food")
        .is_some_and(|tag| tag.contains(u32::from(item.raw())))
}

/// `Turtle.canFallInLove`: not while carrying an egg (true for another mob).
pub fn allows_love(mob: &Mob) -> bool {
    match &mob.species {
        super::super::species::Species::Turtle(data) => !data.has_egg,
        _ => true,
    }
}

/// The mob's sound events: the adult's or the baby's set.
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let baby = mob.is_baby();
    MobSoundSet {
        ambient: sound_id("minecraft:entity.turtle.ambient"),
        hurt: sound_id(if baby {
            "minecraft:entity.turtle.hurt_baby"
        } else {
            "minecraft:entity.turtle.hurt"
        }),
        death: sound_id(if baby {
            "minecraft:entity.turtle.death_baby"
        } else {
            "minecraft:entity.turtle.death"
        }),
        step: sound_id(if baby {
            "minecraft:entity.turtle.shamble_baby"
        } else {
            "minecraft:entity.turtle.shamble"
        }),
    }
}

/// `Turtle.ageBoundaryReached`'s gift loot (`gameplay/turtle_grow`) at the age boundary: an
/// adult turtle drops the table's stacks at its position when the world allows mob drops.
pub fn age_boundary_reached(world: &mut dyn BlockWorld, id: i32) {
    if !world.context_ref().rules.mob_drops {
        return;
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    if !matches!(mob.species, super::super::species::Species::Turtle(_)) || mob.is_baby() {
        return;
    }
    let pos = entity.base.pos;
    let Some(this) = crate::enchant::location::facts_from_world(
        world.as_dyn(),
        crate::entity::EntityRef::Stored(id),
    ) else {
        return;
    };
    let params = crate::loot::eval::EntityRoll {
        this: &this,
        attacker: None,
        direct_attacker: None,
        source: None,
        killed_by_player: false,
        attacking_player: None,
    };
    let origin = crate::enchant::condition::block_containing(pos);
    let stacks = crate::loot::entity::roll(world, TURTLE_GROW, 0, &params, origin, 0.0);
    for stack in stacks {
        crate::entity::mob::death::spawn_at_location(world, [pos.x, pos.y, pos.z], stack);
    }
}

/// `BuiltInLootTables.TURTLE_GROW`.
pub const TURTLE_GROW: &str = "minecraft:gameplay/turtle_grow";

/// The turtle fields of `cx`, cloned.
pub fn data(cx: &MobCtx<'_>) -> Option<TurtleData> {
    match &cx.mob().species {
        super::super::species::Species::Turtle(turtle) => Some(turtle.clone()),
        _ => None,
    }
}

/// Changes the turtle fields of `cx` and writes the synched values.
pub fn set(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut TurtleData)) {
    let type_id = cx.type_id();
    let updated = match &mut cx.mob_mut().species {
        super::super::species::Species::Turtle(turtle) => {
            f(turtle);
            Some(turtle.clone())
        }
        _ => None,
    };
    if let Some(turtle) = updated {
        sync_data(type_id, &turtle, &mut cx.base_mut().data);
    }
}

/// Whether the turtle in `cx` is in water.
pub fn in_water(cx: &MobCtx<'_>) -> bool {
    cx.base().physics.in_water
}

/// Whether the block at `pos` holds water fluid.
fn water_at(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    crate::fluids::state::fluid_state(world.state(pos)).is_water()
}

/// `TurtleEggBlock.onSand(level, pos)`: `#minecraft:sand` below `pos`.
fn on_sand(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    crate::blocks::families::state::in_static_tag(
        world.state(BlockPos::new(pos.x, pos.y - 1, pos.z)),
        "minecraft:sand",
    )
}

/// `Turtle.getWalkTargetValue(pos)`: water is 10 while not going home, sand is 10, else the
/// light cost. `None` for another mob.
pub fn walk_target_value(cx: &MobCtx<'_>, pos: BlockPos) -> Option<f32> {
    let turtle = data(cx)?;
    if !turtle.going_home && water_at(cx.world.as_dyn(), pos) {
        return Some(10.0);
    }
    Some(if on_sand(cx.world.as_dyn(), pos) {
        10.0
    } else {
        crate::entity::ai::random_pos::light_cost(cx.world.as_dyn(), pos)
    })
}

/// `TurtlePathNavigation.isStableDestination(pos)`: water while traveling, else the block
/// below is not air. `None` for another mob.
pub fn stable_destination(cx: &MobCtx<'_>, pos: BlockPos) -> Option<bool> {
    let turtle = data(cx)?;
    Some(match turtle.travel_pos {
        Some(_) => water_at(cx.world.as_dyn(), pos),
        None => !plank_data::blocks::is_air(cx.world.state(BlockPos::new(pos.x, pos.y - 1, pos.z))),
    })
}

/// `Turtle.getAmbientSound`'s land variant: the land ambient when not in water, on ground
/// and adult; `None` falls back to the base ambient.
pub fn ambient_override(in_water: bool, on_ground: bool, baby: bool) -> Option<u32> {
    if !in_water && on_ground && !baby {
        sound_id("minecraft:entity.turtle.ambient_land")
    } else {
        None
    }
}

/// `Turtle.travelInWater`'s sink: no target and (not going home or home farther than 20).
pub fn sinks_while_swimming(mob: &Mob, pos: Vec3) -> bool {
    let Some(data) = (match &mob.species {
        super::super::species::Species::Turtle(data) => Some(data),
        _ => None,
    }) else {
        return false;
    };
    mob.mob.target.is_none() && (!data.going_home || !closer(data.home_pos, pos, 20.0))
}

/// Stops the turtle's own pace and forward push.
fn halt(cx: &mut MobCtx<'_>) {
    let body = &mut cx.mob_mut().mob.body;
    body.speed = 0.0;
    body.zza = 0.0;
}

/// `TurtleMoveControl`: the speed updates, then the `MOVE_TO` turn while the navigation is
/// running.
pub fn move_control(cx: &mut MobCtx<'_>, moves: &mut MoveControl, nav_done: bool) {
    update_speed(cx);
    // Not steering to a wanted point: the turn stops here.
    if moves.operation != MoveOperation::MoveTo || nav_done {
        halt(cx);
        return;
    }
    let wanted = moves.wanted;
    let pos = cx.base().pos;
    let eastward = wanted.x - pos.x;
    let upward = wanted.y - pos.y;
    let northward = wanted.z - pos.z;
    let span = (eastward * eastward + upward * upward + northward * northward).sqrt();
    if span < 1.0e-5 {
        halt(cx);
        return;
    }
    // Float order stays: the rise is normalised before the yaw cast, the turn,
    // the speed cast with its easing, and the lift.
    let rise_share = upward / span;
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
    let wanted_yaw = (crate::util::mth::atan2(northward, eastward) * 180.0
        / f64::from(std::f32::consts::PI)) as f32
        - 90.0;
    let yaw = rotlerp(cx.base().yaw, wanted_yaw, 90.0);
    cx.base_mut().yaw = yaw;
    let speed_modifier = moves.speed_modifier;
    let movement_speed = cx.attribute("minecraft:movement_speed");
    let body = &mut cx.mob_mut().mob.body;
    body.body_yaw = yaw;
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float cast")]
    let paced_speed = (speed_modifier * movement_speed) as f32;
    let speed = body.speed + 0.125 * (paced_speed - body.speed);
    body.speed = speed;
    body.zza = speed;
    let lift = f64::from(speed) * rise_share * 0.1;
    cx.base_mut().motion.y += lift;
}

/// `TurtleMoveControl.updateSpeed`: in water the motion lifts by 0.005, the speed halves
/// when home is farther than 16 and a baby's thirds, all with floors; on ground the speed
/// halves with a floor.
pub fn update_speed(cx: &mut MobCtx<'_>) {
    let mut speed = cx.mob().mob.body.speed;
    if in_water(cx) {
        cx.base_mut().motion.y += 0.005;
        speed = swim_speed(cx, speed);
    } else if cx.base().on_ground {
        speed = slowed(speed, 2.0, 0.06);
    }
    // The forward input follows the speed, changed or not.
    let body = &mut cx.mob_mut().mob.body;
    body.speed = speed;
    body.zza = speed;
}

/// What is left of `speed` for a swimming turtle: it dawdles far from home, and a baby is
/// slower still. The two slowdowns stack in that order, each with its own floor.
fn swim_speed(cx: &MobCtx<'_>, mut speed: f32) -> f32 {
    let at = cx.base().pos;
    let near_home = data(cx).is_some_and(|turtle| closer(turtle.home_pos, at, 16.0));
    if !near_home {
        speed = slowed(speed, 2.0, 0.08);
    }
    if cx.mob().is_baby() {
        speed = slowed(speed, 3.0, 0.06);
    }
    speed
}

/// `speed` cut to one part in `parts`, but never below `floor`.
fn slowed(speed: f32, parts: f32, floor: f32) -> f32 {
    (speed / parts).max(floor)
}

/// `BlockPos.closerToCenterThan(Vec3, double)`.
pub fn closer(block: BlockPos, pos: Vec3, distance: f64) -> bool {
    crate::entity::ai::navigation::closer_to_center_than(block, pos, distance)
}

/// The block position of a position (`Mth.floor` per axis).
pub fn block_of(pos: Vec3) -> BlockPos {
    crate::entity::ai::goal::target::block_of(pos)
}

/// Sets a fresh turtle's home position (the egg it hatched from).
pub fn set_home_pos(entity: &mut crate::entity::Entity, pos: BlockPos) {
    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let super::super::species::Species::Turtle(turtle) = &mut mob.species
    {
        turtle.home_pos = pos;
    }
}

/// Sets a fresh turtle's age to the baby start (a hatched egg's turtles): the ageable state
/// and the baby box.
pub fn set_baby(entity: &mut crate::entity::Entity) {
    crate::entity::mob::breeding::set_age_of(entity, crate::entity::mob::breeding::BABY_START_AGE);
}

#[cfg(test)]
#[path = "turtle/tests.rs"]
mod tests;
