//! Entities in fluids (M10 design D11, EN §1.6): `Entity.updateInWaterStateAndDoFluidPushing`
//! and `updateFluidOnEyes`.
//!
//! Water first, then lava, each a scan of the blocks in the box (deflated by 0.001) holding
//! that fluid whose top (block Y + fluid height) is not below the box bottom: the height over
//! the entity's own box bottom (the largest), and, for an entity pushed by fluids, the flow vectors
//! ([`crate::fluids::flow::flow_vector`]) summed (each scaled by the height found so far while
//! it is under 0.4) and counted. A non-zero sum is averaged, normalised for non-players,
//! scaled (water 0.014; lava 0.0023333333333333335, or 0.007 where the dimension has
//! `fast_lava`) and, when the lateral motion plus the push is still under 0.003 long, the
//! push is between 1e-5 and 0.0045, stretched to exactly 0.0045; then added to the motion. An
//! entity touching an unloaded chunk (its box grown by one) sees no fluid.
//!
//! Touching water resets the fall distance and, on entering (not on the first tick), plays the
//! splash: `entity.generic.splash`, below a volume of 0.25 the species' own (monsters and
//! hoglins, dolphins, axolotls) (players: `entity.player.splash`, or the high-speed splash at
//! 0.25 or more; a player's splash is not sent to the player) with the volume
//! `min(1, √(0.2 vx² + vy² + 0.2 vz²) × 0.2)` (a controlling passenger's motion × 0.9)
//! and the pitch `1 ± 0.4` from the entity random, then the particle draws:
//! `1 + width * 20` rounds of 3 doubles (the bubble loop) then 2 (the splash loop) on
//! the entity random (rounded up as each loop runs), and last the `splash` game event. 26.3's
//! experience orbs and 26.4's area effect clouds do not splash.

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::collide::floor;
use super::inside::{ContactBody, is_type, play_entity_sound};
use crate::entity::EntityRef;
use crate::fluids::flow::flow_vector;
use crate::fluids::state::fluid_state;
use crate::world::BlockWorld;

/// Water's push scale.
pub const WATER_PUSH: f64 = 0.014;
/// Lava's push scale.
pub const LAVA_PUSH: f64 = 0.002_333_333_333_333_333_5;
/// Lava's push scale where the dimension has `gameplay/fast_lava`.
pub const FAST_LAVA_PUSH: f64 = 0.007;
/// The smallest push given to an entity barely moving sideways.
pub const MIN_PUSH: f64 = 0.004_500_000_000_000_000_5;

/// `Entity.fluidHeight` for water and lava after an update.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FluidHeights {
    /// Height of water over the entity box bottom (0 when not in water).
    pub water: f64,
    /// Height of lava over the entity box bottom (0 when not in lava).
    pub lava: f64,
    /// Touching water (`isInWater`).
    pub in_water: bool,
    /// Touching lava (`isInLava` once past the first tick).
    pub in_lava: bool,
}

/// Whether the box of the stored entity `id` touches water now; nothing is changed.
pub fn touches_water(world: &dyn BlockWorld, id: i32) -> bool {
    ContactBody::of_stored(world, id).is_some_and(|body| scan(world, &body, true).is_some())
}

/// `Entity.updateInWaterStateAndDoFluidPushing` (and the lava part) for `entity`: pushes it
/// and returns the heights. A stored entity is changed in the store (motion, fall distance,
/// "in water"; its first tick, `tick_count` ≤ 1, plays no splash); for a player only the
/// heights are read (PL runs [`update_body`] on its own body).
pub fn update_fluid_state(world: &mut dyn BlockWorld, entity: EntityRef) -> FluidHeights {
    match entity {
        EntityRef::Stored(id) => {
            let Some(mut body) = ContactBody::of_stored(world, id) else {
                return FluidHeights::default();
            };
            let first_tick = body.tick_count <= 1;
            let before = body.clone();
            let heights = update_body(world, &mut body, first_tick);
            super::inside::write_back(world, &before, &body);
            heights
        }
        EntityRef::Player(id) => {
            let Some(facts) = world.players().iter().find(|p| p.entity_id == id).copied() else {
                return FluidHeights::default();
            };
            let body = ContactBody {
                pushed_by_fluid: false,
                ..ContactBody::of_player(&facts)
            };
            let (in_water, water) = scan(world, &body, true).map_or((false, 0.0), |s| (true, s.0));
            let (in_lava, lava) = scan(world, &body, false).map_or((false, 0.0), |s| (true, s.0));
            FluidHeights {
                water,
                lava,
                in_water,
                in_lava,
            }
        }
    }
}

/// [`update_fluid_state`] on `body` (`first_tick`: the entity's first tick, no splash).
pub fn update_body(
    world: &mut dyn BlockWorld,
    body: &mut ContactBody,
    first_tick: bool,
) -> FluidHeights {
    let mut heights = FluidHeights::default();
    // 26.4 keeps one accumulator per fluid type and sums every impulse before the minimum
    // test; 26.3 applies each fluid's current on its own.
    let in_26_4 = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    if in_26_4 {
        // The fluid update resets the touched-fluid marks (`Tracker.reset`).
        body.touched_water = false;
    }
    let mut impulse = Vec3::ZERO;
    let water = if in_26_4 {
        push_impulse(world, body, true, WATER_PUSH).map(|(height, push)| {
            impulse = add(impulse, push);
            height
        })
    } else {
        push(world, body, true, WATER_PUSH)
    };
    if let Some(water) = water {
        heights.water = water;
        heights.in_water = true;
        if !body.in_water && !first_tick {
            water_splash_effect(world, body);
        }
        body.fall_distance = 0.0;
        body.in_water = true;
    } else {
        body.in_water = false;
    }
    let lava_scale = if world.context_ref().environment.fast_lava {
        FAST_LAVA_PUSH
    } else {
        LAVA_PUSH
    };
    let lava = if in_26_4 {
        push_impulse(world, body, false, lava_scale).map(|(height, push)| {
            impulse = add(impulse, push);
            height
        })
    } else {
        push(world, body, false, lava_scale)
    };
    if let Some(lava) = lava {
        heights.lava = lava;
        heights.in_lava = !first_tick;
    }
    if in_26_4 {
        apply_impulse(body, impulse);
    }
    // The heights stay on the body for the 26.4 fall multiplier (the next update replaces
    // them).
    body.fluid_heights = heights;
    heights
}

/// `Entity.doWaterSplashEffect`: the sound, the particle draws, then `splash`. 26.3's
/// experience orbs and 26.4's area effect clouds do nothing, and so does a spectator.
fn water_splash_effect(world: &mut dyn BlockWorld, body: &ContactBody) {
    let silent = if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        "minecraft:area_effect_cloud"
    } else {
        "minecraft:experience_orb"
    };
    if is_type(body.type_id, silent) || (body.entity.is_player() && body.no_physics) {
        return;
    }
    splash(world, body);
    let context = crate::world::game_event::GameEventContext::of(body.entity).with_flags(
        crate::world::game_event::SourceFlags {
            spectator: false,
            stepping_carefully: body.sneaking,
            dampens_vibrations: false,
        },
    );
    world.post_game_event(
        crate::world::game_event::GameEvent::SPLASH,
        body.pos,
        &context,
    );
}

/// `AbstractCubeMob.onSyncedDataUpdated`: a cube whose size changed while it is in water
/// splashes one time in 20.
pub(crate) fn splash_after_resize(world: &mut dyn BlockWorld, id: i32) {
    let Some(body) = ContactBody::of_stored(world.as_dyn(), id) else {
        return;
    };
    if body.in_water && world.context().entity_random.next_int(20) == 0 {
        water_splash_effect(world, &body);
    }
}

/// `applyCurrentsTo`: the summed impulse is stretched to 0.0045 when the lateral motion plus
/// it is under 0.003 long and it is between 1e-5 and 0.0045, then added once.
fn apply_impulse(body: &mut ContactBody, impulse: Vec3) {
    if impulse == Vec3::ZERO {
        return;
    }
    let motion = body.motion;
    let (combined_x, combined_z) = (motion.x + impulse.x, motion.z + impulse.z);
    let length = length(impulse);
    let impulse = if combined_x * combined_x + combined_z * combined_z < 9.0e-6
        && length > f64::from(1.0e-5_f32)
        && length < MIN_PUSH
    {
        mul(normalize(impulse), MIN_PUSH)
    } else {
        impulse
    };
    body.motion = Vec3::new(
        motion.x + impulse.x,
        motion.y + impulse.y,
        motion.z + impulse.z,
    );
}

/// The sum of two vectors.
fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

/// `Vec3.lengthSqr`.
fn length_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.y * v.y + v.z * v.z
}

/// The 26.4 impulse of one fluid type: its accumulator's flow normalised (or averaged for a
/// player) and scaled, zero for an empty or tiny accumulator.
fn push_impulse(
    world: &dyn BlockWorld,
    body: &ContactBody,
    water: bool,
    scale: f64,
) -> Option<(f64, Vec3)> {
    let (height, flow, count) = scan(world, body, water)?;
    if count == 0 || length_sqr(flow) < f64::from(1.0e-5_f32) {
        return Some((height, Vec3::ZERO));
    }
    let flow = if body.entity.is_player() {
        mul(flow, 1.0 / f64::from(count))
    } else {
        normalize(flow)
    };
    Some((height, mul(flow, scale)))
}

/// The height of the lava over the box bottom of the stored entity `id` (`None` when it is not
/// touching lava), without pushing it: `Entity.getFluidHeight(LAVA)` as an update would set it
/// (M11c1 NF: the strider's shivering, its `isInLava`).
pub fn lava_height(world: &dyn BlockWorld, id: i32) -> Option<f64> {
    let body = ContactBody::of_stored(world, id)?;
    scan(world, &body, false).map(|(height, _, _)| height)
}

/// `updateFluidHeightAndDoFluidPushing(fluid, scale)`: the height when touching the fluid
/// (`None` otherwise), the push added to the body's motion.
fn push(world: &dyn BlockWorld, body: &mut ContactBody, water: bool, scale: f64) -> Option<f64> {
    let (height, flow, count) = scan(world, body, water)?;
    // `CurrentAccumulator.applyTo`: an accumulated current shorter than 1e-5 (squared) is
    // skipped (26.4's `getImpulse` has the same test).
    if length_sqr(flow) < f64::from(1.0e-5_f32) {
        return Some(height);
    }
    if length(flow) > 0.0 {
        let mut flow = if count > 0 {
            mul(flow, 1.0 / f64::from(count))
        } else {
            flow
        };
        if !body.entity.is_player() {
            flow = normalize(flow);
        }
        flow = mul(flow, scale);
        let motion = body.motion;
        // 26.3: each lateral axis of the old motion under 0.003 and the impulse under 0.0045:
        // stretched to exactly 0.0045. (26.4 tests the length of the sum, see
        // [`apply_impulse`].)
        if motion.x.abs() < 0.003 && motion.z.abs() < 0.003 && length(flow) < MIN_PUSH {
            flow = mul(normalize(flow), MIN_PUSH);
        }
        body.motion = Vec3::new(motion.x + flow.x, motion.y + flow.y, motion.z + flow.z);
    }
    Some(height)
}

/// The scan of one fluid (water or lava): the height over the entity box bottom, the summed flow
/// and its count; `None` when not touching it.
fn scan(world: &dyn BlockWorld, body: &ContactBody, water: bool) -> Option<(f64, Vec3, i32)> {
    let b = body.bounding_box();
    if touching_unloaded_chunk(world, &b) {
        return None;
    }
    let e = 0.001;
    let mut area = [b[0] + e, b[1] + e, b[2] + e, b[3] - e, b[4] - e, b[5] - e];
    // `Entity.getFluidInteractionBox`: a boat the entity rides may cut the box at its hull
    // (or drop it entirely while it floats above the passenger's top).
    if let Some(vehicle) = vehicle_of(world, body.entity)
        && crate::entity::vehicle::boat::is_boat(world, vehicle)
    {
        area = crate::entity::vehicle::boat::modify_passenger_fluid_box(world, vehicle, area)?;
    }
    let (x0, x1) = (floor(area[0]), ceil(area[3]));
    let (y0, y1) = (floor(area[1]), ceil(area[4]));
    let (z0, z1) = (floor(area[2]), ceil(area[5]));
    // A first pass over the chunks (cheap reads, any order): a box in no fluid of the kind,
    // the usual case, ends here; otherwise the exact X, Y, Z walk below sums the flows.
    if x0 < x1 && y0 < y1 && z0 < z1 {
        let expected = i64::from(x1 - x0) * i64::from(y1 - y0) * i64::from(z1 - z0);
        let mut visited = 0_i64;
        let mut any = false;
        world.for_each_state(
            BlockPos::new(x0, y0, z0),
            BlockPos::new(x1 - 1, y1 - 1, z1 - 1),
            &mut |_, state| {
                visited += 1;
                if !any {
                    let fluid = fluid_state(state);
                    any = if water {
                        fluid.is_water()
                    } else {
                        fluid.is_lava()
                    };
                }
            },
        );
        if visited == expected && !any {
            return None;
        }
    }
    let mut height = 0.0_f64;
    let mut touching = false;
    let mut flow = Vec3::ZERO;
    let mut count = 0;
    for x in x0..x1 {
        for y in y0..y1 {
            for z in z0..z1 {
                let pos = BlockPos::new(x, y, z);
                let state = world.state(pos);
                let fluid = fluid_state(state);
                let matches = if water {
                    fluid.is_water()
                } else {
                    fluid.is_lava()
                };
                if !matches {
                    continue;
                }
                let top = f64::from(y) + f64::from(fluid.height(world, pos));
                if top < area[1] {
                    continue;
                }
                touching = true;
                // The official height is over the entity's own box bottom, not the
                // 0.001-deflated interaction box used for the contact test.
                height = height.max(top - b[1]);
                if body.pushed_by_fluid {
                    let mut current = flow_vector(world, pos, state);
                    if height < 0.4 {
                        current = mul(current, height);
                    }
                    flow = Vec3::new(flow.x + current.x, flow.y + current.y, flow.z + current.z);
                    count += 1;
                }
            }
        }
    }
    touching.then_some((height, flow, count))
}

/// The entity id of the vehicle `entity` rides (`Entity.getVehicle`).
fn vehicle_of(world: &dyn BlockWorld, entity: EntityRef) -> Option<i32> {
    match entity {
        EntityRef::Stored(id) => world.context_ref().entities.get(id)?.base.vehicle,
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|p| p.entity_id == id)
            .and_then(|p| p.vehicle),
    }
}

/// `touchingUnloadedChunk`: some chunk under the box grown by one is not loaded.
pub(crate) fn touching_unloaded_chunk(world: &dyn BlockWorld, b: &Aabb) -> bool {
    let (x0, x1) = (floor(b[0] - 1.0) >> 4, ceil(b[3] + 1.0) >> 4);
    let (z0, z1) = (floor(b[2] - 1.0) >> 4, ceil(b[5] + 1.0) >> 4);
    let y = world.min_y();
    (x0..=x1).any(|cx| (z0..=z1).any(|cz| !world.is_loaded(BlockPos::new(cx << 4, y, cz << 4))))
}

/// The motion that sets the splash's volume and its factor: the controlling passenger's, or
/// the entity's own.
fn splash_motion(world: &dyn BlockWorld, body: &ContactBody) -> (Vec3, f32) {
    if let EntityRef::Stored(id) = body.entity {
        if crate::entity::riding::controlling_player_of_level(world, id).is_some() {
            return (crate::entity::riding::RIDING_PLAYER_MOTION, 0.9);
        }
        if let Some(rider) = crate::entity::mount::controlling_passenger(world, id) {
            let motion = world
                .context_ref()
                .entities
                .get(rider)
                .map_or(Vec3::ZERO, |e| e.base.motion);
            return (motion, 0.9);
        }
    }
    (body.motion, 0.2)
}

/// `getSwimSplashSound` of a type: the monsters' and the hoglin's, the dolphin's, the
/// axolotl's, else the generic one.
fn species_splash(type_id: i32) -> &'static str {
    match crate::entity::types::type_name(type_id) {
        Some("minecraft:dolphin") => "minecraft:entity.dolphin.splash",
        Some("minecraft:axolotl") => "minecraft:entity.axolotl.splash",
        Some(
            "minecraft:blaze"
            | "minecraft:bogged"
            | "minecraft:breeze"
            | "minecraft:cave_spider"
            | "minecraft:creaking"
            | "minecraft:creeper"
            | "minecraft:drowned"
            | "minecraft:elder_guardian"
            | "minecraft:enderman"
            | "minecraft:endermite"
            | "minecraft:evoker"
            | "minecraft:frostbite"
            | "minecraft:giant"
            | "minecraft:guardian"
            | "minecraft:hoglin"
            | "minecraft:husk"
            | "minecraft:illusioner"
            | "minecraft:parched"
            | "minecraft:piglin"
            | "minecraft:piglin_brute"
            | "minecraft:pillager"
            | "minecraft:ravager"
            | "minecraft:silverfish"
            | "minecraft:skeleton"
            | "minecraft:spider"
            | "minecraft:stray"
            | "minecraft:vex"
            | "minecraft:vindicator"
            | "minecraft:warden"
            | "minecraft:witch"
            | "minecraft:wither"
            | "minecraft:wither_skeleton"
            | "minecraft:zoglin"
            | "minecraft:zombie"
            | "minecraft:zombie_villager"
            | "minecraft:zombified_piglin",
        ) => "minecraft:entity.hostile.splash",
        _ => "minecraft:entity.generic.splash",
    }
}

/// `doWaterSplashEffect`; see the module documentation.
#[allow(clippy::cast_possible_truncation, reason = "Java's (float) casts")]
fn splash(world: &mut dyn BlockWorld, body: &ContactBody) {
    let (v, factor) = splash_motion(world.as_dyn(), body);
    let lateral = f64::from(0.2_f32);
    let speed = (v.x * v.x * lateral + v.y * v.y + v.z * v.z * lateral).sqrt() as f32;
    let volume = (speed * factor).min(1.0);
    let player = body.entity.is_player() || is_type(body.type_id, "minecraft:player");
    let sound = match (player, volume < 0.25) {
        (true, true) => "minecraft:entity.player.splash",
        (true, false) => "minecraft:entity.player.splash.high_speed",
        (false, true) => species_splash(body.type_id),
        (false, false) => "minecraft:entity.generic.splash",
    };
    let pitch = {
        let random = &mut world.context().entity_random;
        1.0 + (random.next_float() - random.next_float()) * 0.4
    };
    play_entity_sound(world, body, sound, volume, pitch);
    let rounds = particle_rounds(body.width);
    let random = &mut world.context().entity_random;
    // The bubble loop: xo, zo and the motion's y drop.
    for _ in 0..rounds {
        random.next_double();
        random.next_double();
        random.next_double();
    }
    // The splash loop: xo and zo.
    for _ in 0..rounds {
        random.next_double();
        random.next_double();
    }
}

/// How many times each particle loop of the splash runs: `i < 1 + width × 20` (floats).
#[allow(clippy::cast_precision_loss, reason = "small loop counts")]
pub fn particle_rounds(width: f32) -> u32 {
    let limit = 1.0 + width * 20.0;
    let mut i = 0_u32;
    while (i as f32) < limit {
        i += 1;
    }
    i
}

/// `updateFluidOnEyes` for `entity`: whether its eyes are in water (inside the surface of the
/// water block that contains them, [`crate::interaction::rules::eyes_in_water`]).
pub fn eyes_in_water(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    let eyes = match entity {
        EntityRef::Stored(id) => match ContactBody::of_stored(world, id) {
            Some(body) => Vec3::new(
                body.pos.x,
                body.pos.y + f64::from(body.eye_height),
                body.pos.z,
            ),
            None => return false,
        },
        EntityRef::Player(id) => match world.players().iter().find(|p| p.entity_id == id) {
            Some(facts) => facts.eyes,
            None => return false,
        },
    };
    eyes_in_water_at(world, eyes)
}

/// Whether eyes at `eyes` are in water.
pub fn eyes_in_water_at(world: &dyn BlockWorld, eyes: Vec3) -> bool {
    crate::interaction::rules::eyes_in_water(&|pos| world.state(pos), eyes)
}

/// `Mth.ceil`, saturating.
#[allow(clippy::cast_possible_truncation, reason = "saturating, like Java")]
fn ceil(value: f64) -> i32 {
    value.ceil() as i32
}

fn length(v: Vec3) -> f64 {
    (v.x * v.x + v.y * v.y + v.z * v.z).sqrt()
}

fn mul(v: Vec3, k: f64) -> Vec3 {
    Vec3::new(v.x * k, v.y * k, v.z * k)
}

/// `Vec3.normalize`: zero when shorter than 1e-5.
fn normalize(v: Vec3) -> Vec3 {
    let l = length(v);
    if l < f64::from(1.0e-5_f32) {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / l, v.y / l, v.z / l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::orb::ExperienceOrb;
    use crate::entity::{Entity, EntityBase, EntityKind};
    use crate::util::java_random::JavaRandom;
    use crate::world::memory::MemoryWorld;

    fn st(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    fn water(level: u8) -> u16 {
        plank_data::blocks::block("minecraft:water")
            .unwrap()
            .state_with(&[("level", &level.to_string())])
            .unwrap()
    }

    fn lava(level: u8) -> u16 {
        plank_data::blocks::block("minecraft:lava")
            .unwrap()
            .state_with(&[("level", &level.to_string())])
            .unwrap()
    }

    fn item_type() -> i32 {
        i32::from(plank_data::entities::entity_type_id("minecraft:item").unwrap())
    }

    fn spawn(world: &mut MemoryWorld, pos: Vec3, motion: Vec3) -> i32 {
        let id = world.context().entity_ids.next();
        let mut base = EntityBase::new(id, 0, item_type(), pos, 0.25, 0.25);
        base.motion = motion;
        base.tick_count = 5;
        world.context().entities.add(Entity {
            base,
            kind: EntityKind::ExperienceOrb(ExperienceOrb::new(1)),
        });
        id
    }

    fn motion(world: &MemoryWorld, id: i32) -> Vec3 {
        world.context_ref().entities.get(id).unwrap().base.motion
    }

    /// Stone under a 3 × 3 area at y = 0; a source at (0, 1, 0) with flowing water (amount 7)
    /// east of it.
    fn stream() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in -2..=3 {
            for z in -2..=2 {
                world.put(BlockPos::new(x, 0, z), st("minecraft:stone"));
            }
        }
        world.put(BlockPos::new(0, 1, 0), water(0));
        world.put(BlockPos::new(1, 1, 0), water(1));
        world
    }

    /// MV-B2: 26.4 keeps one accumulator per fluid type, so source and flowing water are
    /// averaged together for a player (both are the one water type).
    #[test]
    fn mv_b2_fluid_accumulator_per_type_in_26_4() {
        use crate::fluids::flow::flow_vector;
        use plank_data::{GameVersion, game_data};

        let mut world = stream();
        let source_pos = BlockPos::new(0, 1, 0);
        let flowing_pos = BlockPos::new(1, 1, 0);
        let source = flow_vector(&world, source_pos, world.state(source_pos));
        let flowing = flow_vector(&world, flowing_pos, world.state(flowing_pos));
        assert!(source.x + flowing.x > 0.0, "{source:?} {flowing:?}");
        // A player box over both cells, deep enough that the height does not scale the flow.
        let mut body = ContactBody {
            entity: EntityRef::Player(77),
            width: 1.0,
            height: 1.8,
            pos: Vec3::new(1.0, 1.0, 0.5),
            ..ContactBody::default()
        };
        game_data::with_version(GameVersion::V26_4, || {
            update_body(&mut world, &mut body, false);
        });
        // One accumulator: the average divides by both cells.
        let expected = f64::midpoint(source.x, flowing.x) * WATER_PUSH;
        assert!(
            (body.motion.x - expected).abs() < 1e-12,
            "{} vs {expected}",
            body.motion.x
        );
    }

    /// MV-B2: 26.4 sums every fluid type's impulse before the minimum test, so water plus
    /// lava is stretched once; 26.3 stretches each on its own.
    #[test]
    fn mv_b2_water_and_lava_impulses_sum_before_the_minimum_in_26_4() {
        use plank_data::{GameVersion, game_data};

        fn mixed() -> MemoryWorld {
            let mut world = MemoryWorld::new();
            // A source of each fluid with a lower neighbour of the same fluid: a flow.
            world.put(BlockPos::new(0, 1, 0), water(0));
            world.put(BlockPos::new(0, 1, 1), water(7));
            world.put(BlockPos::new(1, 1, 0), lava(0));
            world.put(BlockPos::new(1, 1, 1), lava(7));
            world
        }
        let pushed = |version: Option<GameVersion>| {
            let mut world = mixed();
            let surface = 1.0 + f64::from(7.0_f32 / 9.0);
            let mut body = ContactBody {
                entity: EntityRef::Player(77),
                width: 1.0,
                height: 1.8,
                pos: Vec3::new(1.0, surface - 0.02, 0.5),
                ..ContactBody::default()
            };
            match version {
                Some(version) => {
                    game_data::with_version(version, || {
                        update_body(&mut world, &mut body, false);
                    });
                }
                None => {
                    update_body(&mut world, &mut body, false);
                }
            }
            body.motion
        };
        let old = pushed(None);
        let new = pushed(Some(GameVersion::V26_4));
        assert!(old.z > new.z, "26.3 {old:?}, 26.4 {new:?}");
    }

    /// A current whose accumulated length squared is under 1e-5 is skipped, not stretched to
    /// the minimum (a box barely touching the surface).
    #[test]
    fn tiny_current_is_skipped() {
        let mut world = stream();
        let surface = 1.0 + f64::from(7.0_f32 / 9.0);
        let mut body = ContactBody {
            entity: EntityRef::Player(77),
            width: 0.6,
            height: 1.8,
            pos: Vec3::new(1.5, surface - 1.0e-6, 0.5),
            in_water: true,
            ..ContactBody::default()
        };
        update_body(&mut world, &mut body, false);
        assert_eq!(body.motion, Vec3::ZERO);
    }

    #[test]
    fn water_push_normalised_minimum() {
        // An item still in the flowing cell (flow (1, 0, 0), height 7/9 ≥ 0.4): the
        // normalised flow × 0.014 is shorter than 0.0045? No: 0.014 is kept as is.
        let mut world = stream();
        let id = spawn(&mut world, Vec3::new(1.5, 1.0, 0.5), Vec3::ZERO);
        let heights = update_fluid_state(&mut world, EntityRef::Stored(id));
        assert!(heights.in_water && !heights.in_lava);
        assert!((heights.water - 7.0_f64 / 9.0).abs() < 1e-6);
        assert_eq!(motion(&world, id), Vec3::new(WATER_PUSH, 0.0, 0.0));
        // Shallow contact (the box bottom 0.02 under the surface): the flow is scaled by the
        // height, then normalised for a non-player, so the push is 0.014 again.
        let mut world = stream();
        let surface = 1.0 + f64::from(7.0_f32 / 9.0);
        let id = spawn(&mut world, Vec3::new(1.5, surface - 0.02, 0.5), Vec3::ZERO);
        update_fluid_state(&mut world, EntityRef::Stored(id));
        assert!((motion(&world, id).x - WATER_PUSH).abs() < 1e-12);
        // A player's push is not normalised: the averaged flow (scaled by the small height)
        // × 0.014 is under 0.0045 with no lateral motion, so it is stretched to 0.0045.
        let mut world = stream();
        let mut body = ContactBody {
            entity: EntityRef::Player(77),
            width: 0.6,
            height: 1.8,
            pos: Vec3::new(1.5, surface - 0.02, 0.5),
            ..ContactBody::default()
        };
        update_body(&mut world, &mut body, false);
        assert!(
            (body.motion.x - MIN_PUSH).abs() < 1e-12,
            "{:?}",
            body.motion
        );
        // Already moving sideways (0.003 or more): no stretch.
        let mut body = ContactBody {
            entity: EntityRef::Player(77),
            width: 0.6,
            height: 1.8,
            pos: Vec3::new(1.5, surface - 0.02, 0.5),
            motion: Vec3::new(0.0, 0.0, 0.003),
            in_water: true,
            ..ContactBody::default()
        };
        update_body(&mut world, &mut body, false);
        assert!(
            body.motion.x > 0.0 && body.motion.x < MIN_PUSH,
            "{:?}",
            body.motion
        );
        // Both axes under 0.003 but the combined lateral motion over it: 26.3 stretches
        // (each axis is tested), 26.4 does not (the length of the sum).
        let pushed_x = |version: Option<plank_data::GameVersion>| {
            let mut world = stream();
            let mut body = ContactBody {
                entity: EntityRef::Player(77),
                width: 0.6,
                height: 1.8,
                pos: Vec3::new(1.5, surface - 0.02, 0.5),
                motion: Vec3::new(0.0029, 0.0, 0.0029),
                in_water: true,
                ..ContactBody::default()
            };
            match version {
                Some(version) => {
                    plank_data::game_data::with_version(version, || {
                        update_body(&mut world, &mut body, false);
                    });
                }
                None => {
                    update_body(&mut world, &mut body, false);
                }
            }
            body.motion.x
        };
        let old = pushed_x(None);
        let new = pushed_x(Some(plank_data::GameVersion::V26_4));
        assert!(old > new, "26.3 stretches ({old}), 26.4 does not ({new})");
        // Touching water resets the fall distance; a still source pushes nothing.
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), st("minecraft:stone"));
        world.put(BlockPos::new(0, 1, 0), water(0));
        let mut body = ContactBody {
            width: 0.25,
            height: 0.25,
            pos: Vec3::new(0.5, 1.2, 0.5),
            fall_distance: 3.0,
            in_water: true,
            ..ContactBody::default()
        };
        update_body(&mut world, &mut body, false);
        assert_eq!(body.fall_distance, 0.0);
        assert_eq!(body.motion, Vec3::ZERO);
        assert!(body.in_water);
    }

    #[test]
    fn lava_push_fast_lava() {
        let lava = |level: u8| {
            plank_data::blocks::block("minecraft:lava")
                .unwrap()
                .state_with(&[("level", &level.to_string())])
                .unwrap()
        };
        for (fast, scale) in [(false, LAVA_PUSH), (true, FAST_LAVA_PUSH)] {
            let mut world = MemoryWorld::new();
            for x in -2..=3 {
                world.put(BlockPos::new(x, 0, 0), st("minecraft:stone"));
            }
            world.put(BlockPos::new(0, 1, 0), lava(0));
            world.put(BlockPos::new(1, 1, 0), lava(2));
            world.context().environment.fast_lava = fast;
            let mut body = ContactBody {
                width: 0.25,
                height: 0.25,
                pos: Vec3::new(1.5, 1.0, 0.5),
                motion: Vec3::new(0.01, 0.0, 0.0),
                ..ContactBody::default()
            };
            let heights = update_body(&mut world, &mut body, false);
            assert!(heights.in_lava && !heights.in_water);
            assert!((body.motion.x - (0.01 + scale)).abs() < 1e-15, "{fast}");
            // The first tick touches lava without counting as in lava.
            let mut body = ContactBody {
                width: 0.25,
                height: 0.25,
                pos: Vec3::new(1.5, 1.0, 0.5),
                ..ContactBody::default()
            };
            assert!(!update_body(&mut world, &mut body, true).in_lava);
        }
    }

    #[test]
    fn splash_sound_and_draws() {
        assert_eq!(particle_rounds(0.25), 6);
        assert_eq!(particle_rounds(0.6), 13);
        assert_eq!(particle_rounds(0.98), 21);
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), water(0));
        world.context().entity_random = JavaRandom::new(42);
        // S7: an item entering water after a 6-block fall (vy −0.5697...): volume 0.1139.
        let vy = -0.569_729_47;
        let id = spawn(
            &mut world,
            Vec3::new(0.5, 0.5, 0.5),
            Vec3::new(0.0, vy, 0.0),
        );
        let mut expected = JavaRandom::new(42);
        let pitch = 1.0 + (expected.next_float() - expected.next_float()) * 0.4;
        // Both particle loops of `doWaterSplashEffect`: 3 doubles then 2 per round.
        for _ in 0..6 * 3 + 6 * 2 {
            expected.next_double();
        }
        let heights = update_fluid_state(&mut world, EntityRef::Stored(id));
        assert!(heights.in_water);
        let events = world.context().events.entities.take();
        let [
            crate::entity::events::EntityEvent::Sound {
                sound,
                source,
                volume,
                pitch: got,
                ..
            },
        ] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        assert_eq!(
            *sound,
            crate::blocks::sign::sound_id("minecraft:entity.generic.splash").unwrap()
        );
        assert_eq!(*source, crate::world::events::SoundSource::Ambient);
        assert!((volume - 0.113_945_89).abs() < 1e-6, "{volume}");
        assert_eq!(*got, pitch);
        assert_eq!(
            world.context().entity_random.next_long(),
            expected.next_long()
        );
        // Already in water: no second splash; on the first tick: none either.
        update_fluid_state(&mut world, EntityRef::Stored(id));
        assert!(world.context().events.entities.is_empty());
        let fresh = spawn(&mut world, Vec3::new(0.5, 0.5, 0.5), Vec3::ZERO);
        world
            .context()
            .entities
            .get_mut(fresh)
            .unwrap()
            .base
            .tick_count = 1;
        update_fluid_state(&mut world, EntityRef::Stored(fresh));
        assert!(world.context().events.entities.is_empty());
        // A fast entry is still the generic splash for a non-player; players switch.
        let mut body = ContactBody {
            entity: EntityRef::Player(9),
            width: 0.6,
            height: 1.8,
            pos: Vec3::new(0.5, 0.5, 0.5),
            motion: Vec3::new(0.0, -2.0, 0.0),
            ..ContactBody::default()
        };
        update_body(&mut world, &mut body, false);
        let events = world.context().events.entities.take();
        let [crate::entity::events::EntityEvent::Sound { sound, volume, .. }] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        assert_eq!(
            *sound,
            crate::blocks::sign::sound_id("minecraft:entity.player.splash.high_speed").unwrap()
        );
        assert!((volume - 0.4).abs() < 1e-6);
    }

    /// A stored boat of type `name` at `pos` with the `status` the tick would compute.
    fn spawn_boat(
        world: &mut MemoryWorld,
        pos: Vec3,
        status: crate::entity::vehicle::BoatStatus,
    ) -> i32 {
        use crate::entity::vehicle::{BoatData, BoatWood, Vehicle, VehicleData, VehicleKind};
        let id = world.context().entity_ids.next();
        let type_id =
            i32::from(plank_data::entities::entity_type_id("minecraft:oak_boat").unwrap());
        let data = BoatData {
            status: Some(status),
            ..BoatData::default()
        };
        world.context().entities.add(Entity {
            base: EntityBase::new(id, 0, type_id, pos, 1.375, 0.5625),
            kind: EntityKind::Vehicle(Vehicle {
                kind: VehicleKind::Boat {
                    wood: BoatWood::Oak,
                    chest: false,
                },
                damage: 0.0,
                hurt_time: 0,
                hurt_dir: 1,
                data: VehicleData::Boat(data),
                leash: None,
                raw: plank_nbt::Compound::new(),
            }),
        });
        id
    }

    /// Makes `rider` ride `vehicle`.
    fn ride(world: &mut MemoryWorld, rider: i32, vehicle: i32) {
        world
            .context()
            .entities
            .get_mut(rider)
            .unwrap()
            .base
            .vehicle = Some(vehicle);
        world
            .context()
            .entities
            .get_mut(vehicle)
            .unwrap()
            .base
            .passenger_ids
            .push(rider);
    }

    #[test]
    fn a_floating_boat_shields_its_passenger_from_the_fluid() {
        use crate::entity::vehicle::BoatStatus;

        let mut world = MemoryWorld::new();
        for x in -2..=2 {
            for z in -2..=2 {
                world.put(BlockPos::new(x, 0, z), water(0));
            }
        }
        let boat = spawn_boat(&mut world, Vec3::new(0.5, 0.1, 0.5), BoatStatus::InWater);
        let rider = spawn(&mut world, Vec3::new(0.5, 0.2, 0.5), Vec3::ZERO);
        ride(&mut world, rider, boat);
        // The hull top (0.6625) is above the rider's box top: no fluid interaction.
        let heights = update_fluid_state(&mut world, EntityRef::Stored(rider));
        assert!(!heights.in_water, "{heights:?}");
        // The boat itself still feels the water.
        let boat_heights = update_fluid_state(&mut world, EntityRef::Stored(boat));
        assert!(boat_heights.in_water, "{boat_heights:?}");
        // A rider taller than the hull keeps a box that starts at the hull top.
        let box_at = |min_y: f64, max_y: f64| [0.0, min_y, 0.0, 1.0, max_y, 1.0];
        assert!(
            crate::entity::vehicle::boat::modify_passenger_fluid_box(
                &world,
                boat,
                box_at(0.2, 0.45)
            )
            .is_none()
        );
        let raised = crate::entity::vehicle::boat::modify_passenger_fluid_box(
            &world,
            boat,
            box_at(0.2, 2.15),
        )
        .unwrap();
        assert!((raised[1] - 0.6625).abs() < 1e-12, "{raised:?}");
        // Under water the boat shields nothing.
        let EntityKind::Vehicle(vehicle) =
            &mut world.context().entities.get_mut(boat).unwrap().kind
        else {
            panic!("a boat");
        };
        let crate::entity::vehicle::VehicleData::Boat(data) = &mut vehicle.data else {
            panic!("boat data");
        };
        data.status = Some(BoatStatus::UnderWater);
        let heights = update_fluid_state(&mut world, EntityRef::Stored(rider));
        assert!(heights.in_water, "{heights:?}");
    }

    #[test]
    fn item_buoyancy_measures_depth_from_the_unshrunk_bottom() {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), water(0));
        let surface = f64::from(8.0_f32 / 9.0);
        // The box bottom 0.1005 under the surface: the official depth is 0.1005, over the
        // item's 0.1 float cutoff; the deflated bottom would measure 0.0995.
        let id = spawn(
            &mut world,
            Vec3::new(0.5, surface - 0.1005, 0.5),
            Vec3::ZERO,
        );
        let heights = update_fluid_state(&mut world, EntityRef::Stored(id));
        assert!(heights.in_water);
        assert!(heights.water > 0.1, "{}", heights.water);
        assert!((heights.water - 0.1005).abs() < 1e-6, "{}", heights.water);
    }

    #[test]
    fn eyes_in_water_by_eye_height() {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), water(0));
        let id = spawn(&mut world, Vec3::new(0.5, 0.2, 0.5), Vec3::ZERO);
        assert!(eyes_in_water(&world, EntityRef::Stored(id)));
        let dry = spawn(&mut world, Vec3::new(0.5, 0.9, 0.5), Vec3::ZERO);
        assert!(!eyes_in_water(&world, EntityRef::Stored(dry)));
    }

    /// `Entity.doWaterSplashEffect` posts `splash` with the source's dampening: an item of a
    /// dampening tag and a warden carry it. 26.3's experience orb has no splash at all.
    #[test]
    fn splash_event_carries_the_source_dampening() {
        use crate::entity::item::ItemEntity;
        use crate::world::game_event::GameEvent;
        use plank_data::{GameVersion, game_data};
        use plank_items::{ItemId, ItemStack};

        fn pool() -> MemoryWorld {
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 0, 0), water(0));
            world.listen(BlockPos::new(0, 4, 0), 16);
            world
        }
        fn add(world: &mut MemoryWorld, type_id: i32, kind: EntityKind) -> i32 {
            let id = world.context().entity_ids.next();
            let pos = Vec3::new(0.5, 0.5, 0.5);
            let base = EntityBase::new(id, 0, type_id, pos, 0.25, 0.25);
            world.context().entities.add(Entity { base, kind });
            id
        }
        fn enter(world: &mut MemoryWorld, id: i32) -> Vec<(GameEvent, bool)> {
            world
                .context()
                .entities
                .get_mut(id)
                .unwrap()
                .base
                .tick_count = 5;
            world.take_game_events();
            update_fluid_state(world, EntityRef::Stored(id));
            world
                .take_game_events()
                .iter()
                .map(|p| (p.event, p.context.source_flags.dampens_vibrations))
                .collect()
        }

        for (name, dampens) in [("minecraft:stick", false), ("minecraft:white_wool", true)] {
            let mut world = pool();
            let stack = ItemStack::of(ItemId::from_name(name).unwrap(), 1);
            let item = EntityKind::Item(Box::new(ItemEntity::new(stack)));
            let id = add(&mut world, item_type(), item);
            assert_eq!(
                enter(&mut world, id),
                [(GameEvent::SPLASH, dampens)],
                "{name}"
            );
        }
        let mut world = pool();
        let id = world.add_mob("minecraft:warden", Vec3::new(0.5, 0.5, 0.5));
        assert_eq!(enter(&mut world, id), [(GameEvent::SPLASH, true)]);

        for (version, splashes) in [(GameVersion::V26_3, false), (GameVersion::V26_4, true)] {
            game_data::with_version(version, || {
                let mut world = pool();
                let type_id =
                    plank_data::entities::entity_type_id("minecraft:experience_orb").unwrap();
                let orb = EntityKind::ExperienceOrb(ExperienceOrb::new(1));
                let id = add(&mut world, i32::from(type_id), orb);
                world.context().entity_random = JavaRandom::new(42);
                let expected: &[(GameEvent, bool)] = if splashes {
                    &[(GameEvent::SPLASH, false)]
                } else {
                    &[]
                };
                assert_eq!(enter(&mut world, id), expected, "{version:?}");
                assert_eq!(world.context().events.entities.is_empty(), !splashes);
                let untouched =
                    world.context().entity_random.next_long() == JavaRandom::new(42).next_long();
                assert_eq!(untouched, !splashes, "{version:?}");
            });
        }
    }

    /// `doWaterSplashEffect`: a slow entry plays the species' splash (the monsters and the
    /// hoglin, the dolphin, the axolotl), a fast one the generic splash; a ridden mob is as
    /// loud as its rider's motion says.
    #[test]
    fn splash_sounds_by_species() {
        let splash = |kind: &str, fall: f64, rider: Option<f64>| {
            let mut world = MemoryWorld::new();
            world.put(BlockPos::new(0, 0, 0), water(0));
            let id = world.add_mob(&format!("minecraft:{kind}"), Vec3::new(0.5, 0.5, 0.5));
            {
                let entity = world.context().entities.get_mut(id).unwrap();
                entity.base.tick_count = 5;
                entity.base.motion = Vec3::new(0.0, -fall, 0.0);
            }
            if let Some(speed) = rider {
                let rider = world.add_mob("minecraft:zombie", Vec3::new(0.5, 3.0, 0.5));
                world.context().entities.get_mut(rider).unwrap().base.motion =
                    Vec3::new(0.0, -speed, 0.0);
                ride(&mut world, rider, id);
            }
            world.context().events.entities.take();
            update_fluid_state(&mut world, EntityRef::Stored(id));
            let events = world.context().events.entities.take();
            let [crate::entity::events::EntityEvent::Sound { sound, volume, .. }] =
                events.as_slice()
            else {
                panic!("{kind}: {events:?}");
            };
            (*sound, *volume)
        };
        let id = |name: &str| {
            crate::blocks::sign::sound_id(&format!("minecraft:entity.{name}.splash")).unwrap()
        };
        for (kind, slow) in [
            ("zombie", "hostile"),
            ("drowned", "hostile"),
            ("guardian", "hostile"),
            ("silverfish", "hostile"),
            ("hoglin", "hostile"),
            ("dolphin", "dolphin"),
            ("axolotl", "axolotl"),
            ("slime", "generic"),
            ("pig", "generic"),
        ] {
            assert_eq!(splash(kind, 0.5, None).0, id(slow), "{kind} slow");
            assert_eq!(splash(kind, 2.0, None).0, id("generic"), "{kind} fast");
        }
        // A chicken jockey: the zombie's motion at 0.9 and the chicken's own splash.
        let (sound, volume) = splash("chicken", 2.0, Some(0.2));
        assert_eq!(sound, id("generic"));
        assert!((volume - 0.18).abs() < 1e-6, "{volume}");
    }

    /// A player riding a vehicle falls by one tick of gravity on the server: that is the
    /// motion its splash is as loud as, not the vehicle's own.
    #[test]
    fn a_player_steered_vehicle_splashes_with_the_riders_fall() {
        let mut world = MemoryWorld::new();
        world.put(BlockPos::new(0, 0, 0), water(0));
        let boat = spawn_boat(
            &mut world,
            Vec3::new(0.5, 0.5, 0.5),
            crate::entity::vehicle::BoatStatus::InAir,
        );
        let mut facts = crate::world::PlayerFacts::standing(50, Vec3::new(0.5, 1.0, 0.5));
        facts.vehicle = Some(boat);
        world.add_player(facts);
        {
            let base = &mut world.context().entities.get_mut(boat).unwrap().base;
            base.tick_count = 5;
            base.motion = Vec3::new(0.0, -2.0, 0.0);
            base.passenger_ids.push(50);
        }
        world.context().events.entities.take();
        update_fluid_state(&mut world, EntityRef::Stored(boat));
        let events = world.context().events.entities.take();
        let [crate::entity::events::EntityEvent::Sound { volume, .. }] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert!((volume - 0.070_56).abs() < 1e-5, "{volume}");
    }
}
