//! Movement goals (M11a design §5 GL, A5): `FloatGoal`, `RandomStrollGoal` (and the
//! water-avoiding stroll), `RestrictSunGoal`, `FleeSunGoal`, `AvoidEntityGoal` and
//! `MoveThroughVillageGoal`, with the world reads they share.
//!
//! Every draw is on the entity random (`E`) in vanilla's order. Random positions come from
//! NV's [`crate::entity::ai::random_pos`].

use plank_types::{BlockPos, Vec3};

use super::door::is_wooden_door;
use super::target::{EntityClass, block_of, dist_sqr, inflate};
use super::{Flags, JUMP, MOVE, reduced_tick_delay};
use crate::entity::ai::navigation::{bottom_center, closer_to_center_than};
use crate::entity::ai::path::path::Path;
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, LivingFacts, Navigator, random_pos};
use crate::entity::mob::MobCtx;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::TargetReason;
use crate::village::poi::{Occupancy, PoiKind};
use crate::world::BlockWorld;

/// `Level.isBrightOutside()`: a dimension with a day cycle whose sky darkening is under 4.
pub(crate) fn is_bright_outside(mob: &MobCtx<'_>) -> bool {
    let environment = mob.environment();
    let fixed_time = matches!(
        environment.dimension,
        "minecraft:the_nether" | "minecraft:the_end"
    );
    !fixed_time && environment.sky_darken < 4
}

/// `canSeeSky(pos)`: full sky light at `pos`.
pub(crate) fn can_see_sky(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    crate::world::light::sky_light(world, pos) >= crate::world::light::MAX_LIGHT
}

/// `getPathfindingCostFromLightLevels(pos)`: the light-dependent magic value minus 0.5 (the
/// dimension's ambient light is 0.1 in the nether, 0 elsewhere).
pub(crate) fn light_cost(world: &dyn BlockWorld, pos: BlockPos) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a light level, 0 to 15")]
    let v = crate::world::light::max_local_raw_brightness(world, pos) as f32 / 15.0;
    let curved = v / (4.0 - 3.0 * v);
    let ambient = if world.context_ref().environment.dimension == "minecraft:the_nether" {
        0.1
    } else {
        0.0
    };
    let magic = ambient * (1.0 - curved) + curved;
    magic - 0.5
}

/// `PathfinderMob.getWalkTargetValue(pos)`: monsters prefer darkness (minus the light cost),
/// animals grass (10 above a grass block, else the light cost), other mobs 0.
pub(crate) fn walk_target_value(mob: &MobCtx<'_>, pos: BlockPos) -> f32 {
    let species = &mob.mob().species;
    // M11c1 SP: a silverfish likes the ground above a block it can hide in.
    if matches!(species, crate::entity::mob::species::Species::Silverfish(_)) {
        let below = mob.world.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
        if crate::blocks::infested::is_compatible_host(below) {
            return 10.0;
        }
    }
    // ES: the enderman's `getWalkTargetValue` is 0; the cubes are no `Animal`.
    if matches!(species, crate::entity::mob::species::Species::Enderman(_))
        || species.cube().is_some()
    {
        0.0
    } else if species.is_monster() {
        -light_cost(&*mob.world, pos)
    } else if species.is_ageable() {
        let below = mob.world.state(BlockPos::new(pos.x, pos.y - 1, pos.z));
        if plank_data::blocks::block_of_state(below)
            .is_some_and(|b| b.name == "minecraft:grass_block")
        {
            10.0
        } else {
            light_cost(&*mob.world, pos)
        }
    } else {
        0.0
    }
}

/// The height of water (`water`) or lava over the bottom of the mob's box
/// (`getFluidHeight`), read from the blocks as the fluid pass found them this tick (the mob
/// has not moved since).
pub(crate) fn fluid_height(mob: &MobCtx<'_>, water: bool) -> f64 {
    let b = mob.base().bounding_box();
    let world = &*mob.world;
    let e = 0.001;
    let area = [b[0] + e, b[1] + e, b[2] + e, b[3] - e, b[4] - e, b[5] - e];
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor / Mth.ceil of a coordinate"
    )]
    let (x0, x1, y0, y1, z0, z1) = (
        area[0].floor() as i32,
        area[3].ceil() as i32,
        area[1].floor() as i32,
        area[4].ceil() as i32,
        area[2].floor() as i32,
        area[5].ceil() as i32,
    );
    let mut height = 0.0_f64;
    for x in x0..x1 {
        for y in y0..y1 {
            for z in z0..z1 {
                let pos = BlockPos::new(x, y, z);
                let Some(state) = world.state_if_loaded(pos) else {
                    return 0.0;
                };
                let fluid = crate::fluids::state::fluid_state(state);
                let matches = if water {
                    fluid.is_water()
                } else {
                    fluid.is_lava()
                };
                if !matches {
                    continue;
                }
                let top = f64::from(y) + f64::from(fluid.height(world, pos));
                if top >= area[1] {
                    height = height.max(top - area[1]);
                }
            }
        }
    }
    height
}

/// `isInWater`: the fluid pass's "touching water".
pub(crate) fn in_water(mob: &MobCtx<'_>) -> bool {
    mob.base().physics.in_water
}

/// `FloatGoal`: jumps out of deep water and lava. Construct it with [`FloatGoal::new`] (the
/// navigation can float from then on).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FloatGoal {}

impl FloatGoal {
    /// `new FloatGoal(mob)`: also `navigation.setCanFloat(true)`.
    pub fn new(nav: &mut dyn Navigator) -> Self {
        nav.set_can_float(true);
        Self {}
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        JUMP
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "FloatGoal"
    }

    /// `canUse`: water deeper than the jump threshold (0.4, or 0 for an eye height under
    /// 0.4), or any lava (the AI runs after the base tick, so `firstTick` is already over).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let eye_height = cx.mob.eye_pos().y - cx.mob.base().pos.y;
        let threshold = if eye_height < 0.4 { 0.0 } else { 0.4 };
        fluid_height(cx.mob, true) > threshold || fluid_height(cx.mob, false) > 0.0
    }

    /// `canContinueToUse` (`canUse`).
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: `E.nextFloat() < 0.8` jumps.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if cx.mob.e().next_float() < 0.8 {
            cx.jump.jump();
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `RandomStrollGoal`, or `WaterAvoidingRandomStrollGoal` when `water_avoiding`.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent options of the goal"
)]
pub struct RandomStrollGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `interval` (120).
    pub interval: i32,
    /// `checkNoActionTime`.
    pub check_no_action_time: bool,
    /// The water-avoiding variant.
    pub water_avoiding: bool,
    /// The water-avoiding `probability` of a default random position (0.001).
    pub probability: f32,
    /// `forceTrigger`.
    pub force_trigger: bool,
    /// `wantedX`, `wantedY`, `wantedZ`.
    pub wanted: Vec3,
}

impl Default for RandomStrollGoal {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl RandomStrollGoal {
    /// `new RandomStrollGoal(mob, speed)`: interval 120, checking `noActionTime`.
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            interval: 120,
            check_no_action_time: true,
            water_avoiding: false,
            probability: 0.001,
            force_trigger: false,
            wanted: Vec3::ZERO,
        }
    }

    /// `new WaterAvoidingRandomStrollGoal(mob, speed)` (probability 0.001).
    pub fn water_avoiding(speed: f64) -> Self {
        Self {
            water_avoiding: true,
            ..Self::new(speed)
        }
    }

    /// `trigger()`: the next `canUse` skips the idle checks.
    pub fn trigger(&mut self) {
        self.force_trigger = true;
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        if self.water_avoiding {
            "WaterAvoidingRandomStrollGoal"
        } else {
            "RandomStrollGoal"
        }
    }

    /// `canUse`: unless forced, false when `noActionTime >= 100`, then
    /// `E.nextInt(reducedTickDelay(interval)) != 0` fails; then a random position.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        // A forced stroll skips both checks; otherwise the idle test comes first, so a
        // long-idle mob spends no interval draw.
        let idle_too_long =
            self.check_no_action_time && cx.mob.mob().mob.body.no_action_time >= 100;
        let may_stroll = self.force_trigger
            || (!idle_too_long && cx.mob.e().next_int(reduced_tick_delay(self.interval)) == 0);
        if !may_stroll {
            return false;
        }
        match self.position(cx) {
            Some(wander_spot) => {
                self.wanted = wander_spot;
                self.force_trigger = false;
                true
            }
            None => false,
        }
    }

    /// `getPosition`: `DefaultRandomPos(10, 7)`; the water-avoiding stroll takes
    /// `LandRandomPos(15, 7)` in water (falling back to the default), else
    /// `LandRandomPos(10, 7)` when `E.nextFloat() >= probability`.
    fn position(&self, cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
        if self.water_avoiding {
            if in_water(cx.mob) {
                if let Some(pos) = random_pos::land_pos(cx.mob, &*cx.nav, 15, 7) {
                    return Some(pos);
                }
            } else if cx.mob.e().next_float() >= self.probability {
                return random_pos::land_pos(cx.mob, &*cx.nav, 10, 7);
            }
        }
        random_pos::default_pos(cx.mob, &*cx.nav, 10, 7)
    }

    /// `canContinueToUse`: the navigation is not done.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !cx.nav.is_done()
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: moves to the wanted position.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Vec3 { x, y, z } = self.wanted;
        cx.nav.move_to_pos(cx.mob, x, y, z, self.speed);
    }

    /// `stop`: the navigation stops.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `RestrictSunGoal`: a ground navigation avoids the sun while it is bright outside and the
/// head slot is empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RestrictSunGoal {}

impl RestrictSunGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RestrictSunGoal"
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        is_bright_outside(cx.mob)
            && cx
                .mob
                .mob()
                .mob
                .equipment
                .get(plank_items::components::equippable::EquipmentSlot::Head)
                .is_empty()
            && cx.nav.is_ground()
    }

    /// `canContinueToUse` (`canUse`).
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: `setAvoidSun(true)`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        if cx.nav.is_ground() {
            cx.nav.set_avoid_sun(true);
        }
    }

    /// `stop`: `setAvoidSun(false)`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        if cx.nav.is_ground() {
            cx.nav.set_avoid_sun(false);
        }
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `FleeSunGoal`: a burning mob under the open sky runs for shade.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FleeSunGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `wantedX`, `wantedY`, `wantedZ`.
    pub wanted: Vec3,
}

impl FleeSunGoal {
    /// `new FleeSunGoal(mob, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            speed,
            wanted: Vec3::ZERO,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "FleeSunGoal"
    }

    /// `canUse`: no target, bright outside, on fire, under the open sky, no helmet, and a
    /// hiding place found.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if cx.mob.target().is_some() || !is_bright_outside(cx.mob) {
            return false;
        }
        let base = cx.mob.base();
        if base.remaining_fire_ticks <= 0 {
            return false;
        }
        if !can_see_sky(&*cx.mob.world, base.block_pos()) {
            return false;
        }
        let head = cx
            .mob
            .mob()
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Head);
        if !head.is_empty() {
            return false;
        }
        let Some(pos) = Self::hide_pos(cx.mob) else {
            return false;
        };
        self.wanted = pos;
        true
    }

    /// `getHidePos`: ten tries of `E` offsets (x and z −10..9, y −3..2) for a position
    /// without sky whose walk target value is negative.
    fn hide_pos(mob: &mut MobCtx<'_>) -> Option<Vec3> {
        let origin = mob.base().block_pos();
        for _ in 0..10 {
            let random = mob.e();
            let dx = random.next_int(20) - 10;
            let dy = random.next_int(6) - 3;
            let dz = random.next_int(20) - 10;
            let pos = BlockPos::new(origin.x + dx, origin.y + dy, origin.z + dz);
            if !can_see_sky(&*mob.world, pos) && walk_target_value(mob, pos) < 0.0 {
                return Some(Vec3::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                ));
            }
        }
        None
    }

    /// `canContinueToUse`: the navigation is not done.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !cx.nav.is_done()
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: moves to the hiding place.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Vec3 { x, y, z } = self.wanted;
        cx.nav.move_to_pos(cx.mob, x, y, z, self.speed);
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `AvoidEntityGoal`: runs from the nearest entity of a class (no creative or spectator
/// player).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AvoidEntityGoal {
    /// `avoidClass`.
    pub class: EntityClass,
    /// `maxDist`.
    pub max_dist: f32,
    /// `walkSpeedModifier`.
    pub walk_speed: f64,
    /// `sprintSpeedModifier`.
    pub sprint_speed: f64,
    /// `toAvoid`.
    pub to_avoid: Option<EntityRef>,
    /// `path`.
    pub path: Option<Path>,
    /// `predicateOnAvoidEntity` (M11b CS).
    pub predicate: AvoidPredicate,
}

/// The extra test an [`AvoidEntityGoal`] puts on the entity to avoid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AvoidPredicate {
    /// None (`EntitySelector.NO_SPECTATORS`' default only).
    #[default]
    None,
    /// The spider's: an armadillo that is not scared.
    NotScaredArmadillo,
    /// The fox's player test (M11d FO): not while defending and not a trusted player.
    FoxPlayer,
    /// The fox's wolf test (M11d FO): a wolf that is not tamed, and not while defending.
    FoxWolf,
    /// The fox's polar bear test (M11d FO): not while defending.
    FoxPolarBear,
    /// The wolf's llama test, run after the plain test has passed: an untamed wolf whose
    /// roll of `nextInt(5)` the llama's strength reaches; the flight drops its target.
    WolfLlama,
}

impl AvoidEntityGoal {
    /// `new AvoidEntityGoal(mob, class, maxDist, walk, sprint)`.
    pub fn new(class: EntityClass, max_dist: f32, walk_speed: f64, sprint_speed: f64) -> Self {
        Self {
            class,
            max_dist,
            walk_speed,
            sprint_speed,
            to_avoid: None,
            path: None,
            predicate: AvoidPredicate::None,
        }
    }

    /// The goal with the extra test `predicate`.
    #[must_use]
    pub const fn with_predicate(mut self, predicate: AvoidPredicate) -> Self {
        self.predicate = predicate;
        self
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "AvoidEntityGoal"
    }

    /// `canUse`: the nearest entity of the class in the box (max distance, ±3) passing the
    /// combat conditions; a position away from it (`DefaultRandomPos.getPosAway(16, 7)`)
    /// that does not bring the mob closer; a path there.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let max = f64::from(self.max_dist);
        let area = inflate(cx.mob.base().bounding_box(), max, 3.0, max);
        let class = self.class;
        let predicate = self.predicate;
        let mob = &*cx.mob;
        let candidates =
            mob.living_in_of(&area, &|type_id, _| class.matches(type_id), &mut |facts| {
                !(facts.is_player && (facts.creative || facts.spectator))
                    && avoid_predicate(mob, predicate, facts)
            });
        let conditions = TargetingConditions::combat().range(max);
        let from = cx.mob.base().pos;
        let Some(avoid) = super::target::nearest(cx, &candidates, &conditions, from) else {
            self.to_avoid = None;
            return false;
        };
        self.to_avoid = Some(avoid.entity);
        let Some(pos) = random_pos::default_pos_away(cx.mob, &*cx.nav, 16, 7, avoid.pos) else {
            return false;
        };
        if dist_sqr(avoid.pos, pos) < dist_sqr(avoid.pos, cx.mob.base().pos) {
            return false;
        }
        self.path = cx.nav.create_path_to_pos(cx.mob, block_of(pos), 0);
        self.path.is_some()
            && (predicate != AvoidPredicate::WolfLlama || flees_llama(cx.mob, avoid.entity))
    }

    /// `canContinueToUse`: the navigation is not done.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !cx.nav.is_done()
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: follows the path at the walk speed.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.drop_quarry(cx);
        cx.nav
            .move_to_path(cx.mob, self.path.clone(), self.walk_speed);
    }

    /// `WolfAvoidEntityGoal`: the fleeing wolf forgets its target.
    fn drop_quarry(&self, cx: &mut AiCx<'_, '_>) {
        if self.predicate == AvoidPredicate::WolfLlama {
            cx.mob.set_target(None, TargetReason::Unknown);
        }
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.to_avoid = None;
    }

    /// `tick`: sprint speed within 7 blocks of the avoided entity, else walk speed.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.drop_quarry(cx);
        let near = self
            .to_avoid
            .and_then(|entity| cx.mob.living(entity))
            .is_some_and(|facts| dist_sqr(cx.mob.base().pos, facts.pos) < 49.0);
        cx.nav.set_speed_modifier(if near {
            self.sprint_speed
        } else {
            self.walk_speed
        });
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `WolfAvoidEntityGoal.avoidLlama`: an untamed wolf rolls `nextInt(5)` against the strength
/// of `llama`; a tamed one rolls nothing and stays.
fn flees_llama(mob: &mut MobCtx<'_>, llama: EntityRef) -> bool {
    use crate::entity::mob::species::Species;

    if matches!(&mob.mob().species, Species::Wolf(wolf) if wolf.tame.tame) {
        return false;
    }
    let EntityRef::Stored(id) = llama else {
        return false;
    };
    let strength = match mob.world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(record)) => match &record.species {
            Species::Llama(data) => data.strength(),
            Species::TraderLlama(data) => data.llama.strength(),
            _ => return false,
        },
        _ => return false,
    };
    strength >= mob.e().next_int(5)
}

/// Whether `facts` passes the avoid goal's extra test `predicate`.
fn avoid_predicate(mob: &MobCtx<'_>, predicate: AvoidPredicate, facts: &LivingFacts) -> bool {
    match predicate {
        AvoidPredicate::None | AvoidPredicate::WolfLlama => true,
        AvoidPredicate::NotScaredArmadillo => match facts.entity {
            EntityRef::Stored(id) => !matches!(
                mob.world.context_ref().entities.get(id).map(|e| &e.kind),
                Some(EntityKind::Mob(record))
                    if crate::entity::mob::kinds::armadillo::is_scared(record)
            ),
            EntityRef::Player(_) => true,
        },
        // M11d FO: the fox avoid goals.
        AvoidPredicate::FoxPlayer => {
            let Some(data) = crate::entity::mob::kinds::fox::data(&mob.mob().species) else {
                return false;
            };
            if data.defending() {
                return false;
            }
            let uuid = match facts.entity {
                EntityRef::Player(id) => mob
                    .world
                    .players()
                    .iter()
                    .find(|player| player.entity_id == id)
                    .map(|player| player.uuid),
                EntityRef::Stored(id) => mob
                    .world
                    .context_ref()
                    .entities
                    .get(id)
                    .map(|entity| entity.base.uuid),
            };
            uuid.is_none_or(|uuid| !data.trusts(uuid))
        }
        AvoidPredicate::FoxWolf => {
            let Some(data) = crate::entity::mob::kinds::fox::data(&mob.mob().species) else {
                return false;
            };
            if data.defending() {
                return false;
            }
            match facts.entity {
                EntityRef::Stored(id) => match mob
                    .world
                    .context_ref()
                    .entities
                    .get(id)
                    .map(|entity| &entity.kind)
                {
                    Some(EntityKind::Mob(record)) => match &record.species {
                        crate::entity::mob::species::Species::Wolf(wolf) => !wolf.tame.tame,
                        _ => true,
                    },
                    _ => true,
                },
                EntityRef::Player(_) => true,
            }
        }
        AvoidPredicate::FoxPolarBear => crate::entity::mob::kinds::fox::data(&mob.mob().species)
            .is_some_and(|data| !data.defending()),
    }
}

/// `MoveThroughVillageGoal`: walks through a village, from one occupied point of interest
/// to another it has not been to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MoveThroughVillageGoal {
    /// `speedModifier`.
    pub speed: f64,
    /// `onlyAtNight`.
    pub only_at_night: bool,
    /// `distanceToPoi`.
    pub distance_to_poi: i32,
    /// `visited`: the points of interest walked to (at most 16 kept).
    pub visited: Vec<BlockPos>,
    /// `poiPos`: the point of interest walked to.
    pub poi: Option<BlockPos>,
    /// `path`: found by `canUse`, followed from `start`.
    pub path: Option<Path>,
}

/// The first occupied village point of interest within 10 of `center` not in `visited`.
fn village_poi(
    world: &mut dyn BlockWorld,
    visited: &[BlockPos],
    center: BlockPos,
) -> Option<BlockPos> {
    world.poi_manager()?.find(
        PoiKind::is_village,
        |poi| !visited.contains(&poi),
        center,
        10,
        Occupancy::IsOccupied,
    )
}

impl MoveThroughVillageGoal {
    /// `new MoveThroughVillageGoal(mob, speed, onlyAtNight, distanceToPoi, canDealWithDoors)`.
    pub fn new(speed: f64, only_at_night: bool, distance_to_poi: i32) -> Self {
        Self {
            speed,
            only_at_night,
            distance_to_poi,
            ..Self::default()
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "MoveThroughVillageGoal"
    }

    /// `canUse`: false without a ground navigation; the visited list trimmed; false by day
    /// when only at night and more than 6 sections from a village; then a path towards a
    /// village point of interest near a random land position.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !cx.nav.is_ground() {
            return false;
        }
        if self.visited.len() > 15 {
            self.visited.remove(0);
        }
        if self.only_at_night && is_bright_outside(cx.mob) {
            return false;
        }
        let pos = cx.mob.base().block_pos();
        if cx.mob.world.poi_sections_to_village(pos.section()) > 6 {
            return false;
        }
        self.path = self.path_into_village(cx, pos);
        self.path.is_some()
    }

    fn path_into_village(&mut self, cx: &mut AiCx<'_, '_>, pos: BlockPos) -> Option<Path> {
        let visited = &self.visited;
        let land = random_pos::land_pos_with_weight(cx.mob, &*cx.nav, 15, 7, |mob, candidate| {
            if mob.world.poi_sections_to_village(candidate.section()) > 1 {
                return f64::NEG_INFINITY;
            }
            village_poi(&mut *mob.world, visited, candidate).map_or(f64::NEG_INFINITY, |poi| {
                let (dx, dy, dz) = (poi.x - pos.x, poi.y - pos.y, poi.z - pos.z);
                -(f64::from(dx).powi(2) + f64::from(dy).powi(2) + f64::from(dz).powi(2))
            })
        })?;
        let poi = village_poi(&mut *cx.mob.world, &self.visited, block_of(land))?;
        self.poi = Some(poi);
        // Only a zombie that breaks doors plans through them.
        let doors = cx
            .mob
            .mob()
            .species
            .zombie()
            .is_some_and(|zombie| zombie.can_break_doors);
        cx.nav.set_can_open_doors(doors);
        let mut path = cx.nav.create_path_to_pos(cx.mob, poi, 0);
        cx.nav.set_can_open_doors(true);
        if path.is_none() {
            let step = random_pos::default_pos_towards(
                cx.mob,
                &*cx.nav,
                10,
                7,
                bottom_center(poi),
                f64::from(std::f32::consts::FRAC_PI_2),
            )?;
            cx.nav.set_can_open_doors(doors);
            path = cx.nav.create_path_to_pos(cx.mob, block_of(step), 0);
            cx.nav.set_can_open_doors(true);
        }
        // A wooden door on the way ends the path at its node.
        let door = path.as_ref()?.nodes.iter().find(|node| {
            is_wooden_door(
                cx.mob
                    .world
                    .state(BlockPos::new(node.x, node.y + 1, node.z)),
            )
        });
        match door.map(crate::entity::ai::path::path::PathNode::pos) {
            Some(door) => cx.nav.create_path_to_pos(cx.mob, door, 0),
            None => path,
        }
    }

    /// `canContinueToUse`: still walking and not yet close to the point of interest.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let distance = f64::from(cx.mob.base().width) + f64::from(self.distance_to_poi);
        !cx.nav.is_done()
            && self
                .poi
                .is_some_and(|poi| !closer_to_center_than(poi, cx.mob.base().pos, distance))
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: follows the path.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.move_to_path(cx.mob, self.path.take(), self.speed);
    }

    /// `stop`: a point of interest reached, or given up on arrival, is remembered.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let distance = f64::from(self.distance_to_poi);
        if let Some(poi) = self.poi
            && (cx.nav.is_done() || closer_to_center_than(poi, cx.mob.base().pos, distance))
        {
            self.visited.push(poi);
        }
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

#[cfg(test)]
#[path = "movement_tests.rs"]
mod tests;
