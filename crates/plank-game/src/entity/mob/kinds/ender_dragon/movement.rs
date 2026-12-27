//! The ender dragon's `aiStep` body: the crystal heal link, the flap timer, the flight
//! history, the phase machine's tick, the steering toward the phase's target, the move and
//! the motion's slide, the parts' placement, the wing knockback and head/neck hurt between
//! the body/wing placement and the head placement, and the wall check (`EnderDragon.aiStep`,
//! `tickPart`, `knockBack`, `hurt`, `checkWalls`).
//!
//! The dragon is not a path mob and does not use `LivingEntity.travel`: its `aiStep` moves it
//! directly by `moveRelative` then `move(SELF, ...)` (no gravity, no collision: `noPhysics`),
//! and the motion is slid horizontally by how much the move went where the dragon aimed. It
//! runs from the kind's `travel` hook because the shared aiStep would otherwise cut its small
//! motion first (the dragon's `aiStep` never calls `LivingEntity.aiStep`); [`super::pre_ai_step`]
//! saves the motion before that cut and this restores it.
//!
//! Draws: `E` once per tick for the crystal search (`nextInt(10)`), the phase's own draws, a
//! contact hurt's draws (its damage pipeline and post-attack effects, only with enchantments
//! in play), and three ints per destroyed wall block. The flap timer's `Math.pow` draws
//! nothing.

#![allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's float layout math casts explicitly"
)]

use plank_types::Vec3;

use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;
use crate::entity::physics::movement::Landing;
use crate::entity::players::{PlayerChange, PlayerPort};
use crate::interaction::place_context::{mth_cos, mth_sin};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;

use super::flight::mth_floor_double;
use super::phases::{DragonBody, PhaseCx};
use super::record::{self, EnderDragonData};

/// `(float) (Math.PI / 180)`, the degrees-to-radians factor of the dragon's math.
pub const DEG: f32 = (std::f64::consts::PI / 180.0) as f32;

/// `Vec3.normalize`: the unit vector, or zero when the length is under `1.0E-4`.
pub fn normalize(v: Vec3) -> Vec3 {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < 1.0e-4 {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}

/// The horizontal length of a vector (`Vec3.horizontalDistance`).
pub fn horizontal_distance(v: Vec3) -> f64 {
    (v.x * v.x + v.z * v.z).sqrt()
}

/// `Mth.wrapDegrees(float)`.
pub fn wrap_degrees_f32(angle: f32) -> f32 {
    let mut normalized = angle % 360.0;
    if normalized >= 180.0 {
        normalized -= 360.0;
    }
    if normalized < -180.0 {
        normalized += 360.0;
    }
    normalized
}

/// `Mth.wrapDegrees(double)`.
pub fn wrap_degrees_f64(angle: f64) -> f64 {
    let mut normalized = angle % 360.0;
    if normalized >= 180.0 {
        normalized -= 360.0;
    }
    if normalized < -180.0 {
        normalized += 360.0;
    }
    normalized
}

/// `Mth.clamp(float, float, float)`.
fn clamp_f32(value: f32, min: f32, max: f32) -> f32 {
    if value < min { min } else { value.min(max) }
}

/// `Mth.clamp(double, double, double)`.
fn clamp_f64(value: f64, min: f64, max: f64) -> f64 {
    if value < min { min } else { value.min(max) }
}

/// `Entity.calculateViewVector(pitch, yaw)` with the current rotations (the head's look at
/// partial tick 1).
pub fn head_look_vector(body: &DragonBody) -> Vec3 {
    let real_x = body.pitch * DEG;
    let real_y = -body.yaw * DEG;
    let y_cos = mth_cos(f64::from(real_y));
    let y_sin = mth_sin(f64::from(real_y));
    let x_cos = mth_cos(f64::from(real_x));
    let x_sin = mth_sin(f64::from(real_x));
    Vec3::new(
        f64::from(y_sin * x_cos),
        f64::from(-x_sin),
        f64::from(y_cos * x_cos),
    )
}

/// The facts of the dragon's record a tick reads.
struct Facts {
    pos: Vec3,
    yaw: f32,
    pitch: f32,
    health: f32,
    max_health: f32,
    tick_count: i32,
    hurt_time: i32,
    dead_or_dying: bool,
}

impl Facts {
    fn read(world: &dyn BlockWorld, id: i32) -> Option<Self> {
        let entity = world.context_ref().entities.get(id)?;
        let EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        Some(Self {
            pos: entity.base.pos,
            yaw: entity.base.yaw,
            pitch: entity.base.pitch,
            health: mob.living.health,
            max_health: mob.living.max_health(),
            tick_count: entity.base.tick_count,
            hurt_time: mob.living.hurt_time,
            dead_or_dying: mob.living.is_dead_or_dying(),
        })
    }
}

/// The dragon's whole server `aiStep` (see the module documentation). No landing: the dragon
/// never reports fall damage.
pub fn ai_step(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
) -> Option<Landing> {
    super::parts::ensure(world, id);
    let facts = Facts::read(world, id)?;
    let mut data = record::take(world, id)?;
    if facts.dead_or_dying {
        // The death animation is `death.rs`; `aiStep` only makes particles then, drawing
        // three floats per tick.
        let random = &mut world.context().entity_random;
        let _ = random.next_float();
        let _ = random.next_float();
        let _ = random.next_float();
        record::put(world, id, data);
        return None;
    }
    let mut body = DragonBody {
        pos: facts.pos,
        // The motion before the shared cut (stashed by the pre hook).
        motion: data.stashed_motion,
        yaw: facts.yaw,
        pitch: facts.pitch,
        health: facts.health,
        max_health: facts.max_health,
        tick_count: facts.tick_count,
        hurt_time: facts.hurt_time,
        y_rot_a: data.y_rot_a,
        head_pos: super::parts::head_pos(world, id).unwrap_or(Vec3::ZERO),
    };
    tend_beacon_link(world, id, &mut body, &mut data);
    // `oFlapTime = flapTime`, then the flap speed from the motion.
    data.o_flap_time = data.flap_time;
    let flap_speed = {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let horizontal = horizontal_distance(body.motion) as f32;
        let mut flap = 0.2_f32 / (horizontal * 10.0 + 1.0);
        flap *= 2.0_f64.powf(body.motion.y) as f32;
        flap
    };
    if data.phases.is_sitting() {
        data.flap_time += 0.1;
    } else if data.in_wall {
        data.flap_time += flap_speed * 0.5;
    } else {
        data.flap_time += flap_speed;
    }
    body.yaw = wrap_degrees_f32(body.yaw);
    data.history.record(body.pos.y, body.yaw);
    // The island graph is built on first use (the heightmap of the ring columns).
    data.nodes.build(world.as_dyn());
    // The phase tick, then the new phase once more when it changed (`aiStep`'s server block).
    // The history and the node graph are taken out so the phase can borrow the world too.
    let mut phases = std::mem::take(&mut data.phases);
    let fight = data.fight;
    let origin = data.fight_origin;
    let in_wall = data.in_wall;
    let mut nodes = std::mem::take(&mut data.nodes);
    let history = std::mem::take(&mut data.history);
    {
        let mut cx = PhaseCx {
            world: &mut *world,
            id,
            body: &mut body,
            history: &history,
            nodes: &mut nodes,
            fight,
            fight_origin: (origin.x, origin.y, origin.z),
        };
        let before = phases.current;
        phases.tick(&mut cx);
        if phases.current != before {
            phases.tick(&mut cx);
        }
        if let Some(target) = phases.fly_target()
            // Paper: `EnderDragon.aiStep` skips the whole movement block for the hover phase
            // ("Don't move when hovering"); vanilla would drift it around its target.
            && phases.current != super::phases::DragonPhase::Hovering
        {
            steer(&mut cx, &phases, target, in_wall);
        }
    }
    data.nodes = nodes;
    data.history = history;
    data.phases = phases;
    data.y_rot_a = body.y_rot_a;
    // `yBodyRot = getYRot()`.
    let body_yaw = body.yaw;
    finish_step(world, players, id, &mut data, &mut body, body_yaw)?;
    None
}

/// The tail of `aiStep` after the steering: place the parts, run the contact block, break
/// the walls touched, and write the body back. `None` when the dragon left the store during
/// the contact (a hurt it dealt came back on it lethally).
fn finish_step(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    data: &mut EnderDragonData,
    body: &mut DragonBody,
    body_yaw: f32,
) -> Option<()> {
    // The head and neck boxes the contact reads are the ones of the previous placement:
    // officially the contact runs before this tick's head and neck placement.
    let head_before = super::parts::box_of(world, id, crate::entity::multipart::PartAnchor::Head);
    let neck_before = super::parts::box_of(world, id, crate::entity::multipart::PartAnchor::Neck);
    // The parts follow the final position.
    super::parts::update(
        world,
        id,
        body.pos,
        body.yaw,
        body.y_rot_a,
        &data.history,
        data.phases.is_sitting(),
        body.hurt_time,
    );
    let boxes = ContactBoxes {
        head_before,
        neck_before,
        wings: [
            super::parts::box_of(world, id, crate::entity::multipart::PartAnchor::Wing(true)),
            super::parts::box_of(world, id, crate::entity::multipart::PartAnchor::Wing(false)),
        ],
        body: super::parts::box_of(world, id, crate::entity::multipart::PartAnchor::Body),
    };
    let wall_boxes = super::parts::boxes(world, id);
    let sitting = data.phases.is_sitting();
    // The data goes back for the contact: a hurt it deals can come back on the dragon
    // (Thorns), and that hurt reads the dragon's record and phase as stored.
    record::put(world, id, std::mem::take(data));
    let health_before = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => mob.living.health,
        _ => body.health,
    };
    contact(world, players, id, sitting, &boxes);
    // `checkWalls`: break what the head, neck and body touch, or remember the wall.
    let mut in_wall = false;
    for bounds in &wall_boxes {
        in_wall |= check_walls(world, bounds);
    }
    // The contact may have hurt (or removed) the dragon: take the record back as it stands.
    let mut data = record::take(world, id)?;
    // A hurt taken during the contact is already in the record (and its health synced); the
    // snapshot body health must not overwrite that loss, but the crystal heal taken into the
    // snapshot earlier this tick stands.
    if let Some(EntityKind::Mob(mob)) = world.context_ref().entities.get(id).map(|e| &e.kind) {
        let taken = (health_before - mob.living.health).max(0.0);
        body.health -= taken;
    }
    data.in_wall = in_wall;
    write_body(world, id, body, body_yaw);
    sync_phase(world, id, data.phases.current);
    record::put(world, id, data);
    Some(())
}

/// The part boxes the contact reads: the head and neck as placed by the previous tick (the
/// contact runs before this tick's head placement), the wings and body as just placed.
struct ContactBoxes {
    head_before: Option<[f64; 6]>,
    neck_before: Option<[f64; 6]>,
    wings: [Option<[f64; 6]>; 2],
    body: Option<[f64; 6]>,
}

/// The contact block of `EnderDragon.aiStep`, between the body/wing placement and the head
/// placement: skipped entirely while the dragon was hurt recently (`!wasHurtRecently()`,
/// its `hurtTime` still running), then in this order: the wing1 knockback, the wing2
/// knockback, the head hurt and the neck hurt. Each query excludes the dragon itself and
/// creative or spectator players (`NO_CREATIVE_OR_SPECTATOR`); the boxes are the wings
/// inflated by (4, 2, 4) and moved down 2, the head and neck inflated by 1. Paper changes
/// only the wing push's call, which passes the dragon as the pushing entity for its
/// pushed-by-entity event; with no listener the motion is the same (that event is not
/// fired here).
fn contact(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    sitting: bool,
    boxes: &ContactBoxes,
) {
    let hurt_time = match world.context_ref().entities.get(id).map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => mob.living.hurt_time,
        _ => return,
    };
    if hurt_time > 0 {
        return;
    }
    let Some(body) = boxes.body else {
        return;
    };
    let (xm, zm) = (
        f64::midpoint(body[0], body[3]),
        f64::midpoint(body[2], body[5]),
    );
    let mut cx = MobCtx { world, players, id };
    for wing in boxes.wings.into_iter().flatten() {
        knock_back(&mut cx, wing, xm, zm, sitting);
        if cx.entity().is_none() {
            return;
        }
    }
    for part in [boxes.head_before, boxes.neck_before].into_iter().flatten() {
        hurt_touch(&mut cx, part);
        if cx.entity().is_none() {
            return;
        }
    }
}

/// `EnderDragon.knockBack`: push every living entity in the wing's box away from the body
/// box centre (`4/d` along the offset, `max(d², 0.1)`, 0.2 up), and hurt it for 5 with the
/// dragon's `mob_attack` source when the dragon is not sitting, the victim was not hurt by
/// a mob in the last two ticks, and the teams allow it. The push is not gated on teams (and
/// Paper's pushed-by-entity event on it is not fired, see [`contact`]).
fn knock_back(cx: &mut MobCtx<'_>, wing: [f64; 6], xm: f64, zm: f64, sitting: bool) {
    let mut area = crate::entity::ai::goal::target::inflate(wing, 4.0, 2.0, 4.0);
    area[1] -= 2.0;
    area[4] -= 2.0;
    for victim in touch_victims(cx, &area) {
        let (xd, zd) = (victim.pos.x - xm, victim.pos.z - zm);
        let dd = (xd * xd + zd * zd).max(0.1);
        push(
            cx,
            victim.entity,
            Vec3::new(xd / dd * 4.0, f64::from(0.2_f32), zd / dd * 4.0),
        );
        if !sitting && hurt_by_mob_gate(cx, victim.entity) && teams_allow_damage(cx, victim.entity)
        {
            let source = touch_source(cx.id);
            cx.hurt(victim.entity, &source, 5.0);
            post_touch(cx, victim.entity, &source);
        }
    }
}

/// `EnderDragon.hurt` of the head and neck boxes: hurt every living entity touched for 10
/// with the dragon's `mob_attack` source, when the teams allow it.
fn hurt_touch(cx: &mut MobCtx<'_>, part: [f64; 6]) {
    let area = crate::entity::ai::goal::target::inflate(part, 1.0, 1.0, 1.0);
    for victim in touch_victims(cx, &area) {
        if teams_allow_damage(cx, victim.entity) {
            let source = touch_source(cx.id);
            cx.hurt(victim.entity, &source, 10.0);
            post_touch(cx, victim.entity, &source);
        }
    }
}

/// The living entities in `area` for one contact query, in index order: the dragon itself
/// and creative or spectator players are out (`NO_CREATIVE_OR_SPECTATOR`), and each entity
/// counts once (a part entry of another dragon resolves to that dragon's own facts here,
/// where vanilla lists the part, which its `hurt`/`knockBack` then pass over).
fn touch_victims(cx: &MobCtx<'_>, area: &[f64; 6]) -> Vec<crate::entity::ai::LivingFacts> {
    let me = EntityRef::Stored(cx.id);
    let mut out: Vec<crate::entity::ai::LivingFacts> = Vec::new();
    for facts in cx.living_in_of(area, &|_, _| true, &mut |facts| {
        facts.entity != me && !(facts.is_player && (facts.creative || facts.spectator))
    }) {
        if !out.iter().any(|seen| seen.entity == facts.entity) {
            out.push(facts);
        }
    }
    out
}

/// `mobAttack(this)`: `minecraft:mob_attack` with the dragon as direct and causing entity.
fn touch_source(id: i32) -> DamageSource {
    let mut source = DamageSource::of("minecraft:mob_attack");
    source.direct = Some(EntityRef::Stored(id));
    source.causing = Some(EntityRef::Stored(id));
    source
}

/// `EnchantmentHelper.doPostAttackEffects` of a contact hurt, run whether the hurt landed
/// or not, as officially: the victim equipment's effects (Thorns) and the dragon's main
/// hand's (its weapon item). The dragon's own record is back in the store while this runs
/// (see [`ai_step`]), so a Thorns hit reads its phase rules.
fn post_touch(cx: &mut MobCtx<'_>, victim: EntityRef, source: &DamageSource) {
    let weapon = match cx.entity().map(|e| &e.kind) {
        Some(EntityKind::Mob(mob)) => mob
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Mainhand)
            .clone(),
        _ => return,
    };
    let world: &mut dyn BlockWorld = cx.world;
    let players: &mut dyn PlayerPort = cx.players;
    crate::entity::projectile::arrow::post_attack_effects(
        world,
        players,
        Some(&weapon),
        victim,
        source,
    );
}

/// `Entity.push(Vec3)` of `target` (Paper's call passes the dragon as the pushing entity;
/// the pushed-by-entity event it fires is not modelled): a finite impulse grows the motion
/// and marks it for sync.
fn push(cx: &mut MobCtx<'_>, target: EntityRef, by: Vec3) {
    if !by.x.is_finite() || !by.y.is_finite() || !by.z.is_finite() {
        return;
    }
    match target {
        EntityRef::Player(player) => {
            cx.players.apply(cx.world, player, PlayerChange::Push(by));
        }
        EntityRef::Stored(id) => {
            if let Some(entity) = cx.world.context().entities.get_mut(id) {
                let base = &mut entity.base;
                base.motion = Vec3::new(
                    base.motion.x + by.x,
                    base.motion.y + by.y,
                    base.motion.z + by.z,
                );
                base.needs_sync = true;
            }
        }
    }
}

/// `livingTarget.getLastHurtByMobTimestamp() < entity.tickCount - 2`: the victim was not
/// hurt by a mob in the last two ticks. A stored victim's stamp is its own tick count at
/// that hurt (kept after the memory expires, as officially); a player's stamp runs on the
/// game-time clock the player port keeps for its last-hurt-by record.
fn hurt_by_mob_gate(cx: &MobCtx<'_>, victim: EntityRef) -> bool {
    match victim {
        EntityRef::Stored(id) => {
            let Some(entity) = cx.world.context_ref().entities.get(id) else {
                return false;
            };
            let EntityKind::Mob(mob) = &entity.kind else {
                return false;
            };
            mob.mob.last_hurt_by_mob_stamp < entity.base.tick_count.wrapping_sub(2)
        }
        EntityRef::Player(player) => {
            let stamp = cx
                .players
                .living(player)
                .and_then(|living| living.last_hurt_by.map(|(_, stamp)| stamp))
                .unwrap_or(0);
            let now = i32::try_from(cx.world.game_time()).unwrap_or(i32::MAX);
            stamp < now.wrapping_sub(2)
        }
    }
}

/// `EnderDragon.doTeamsAllowDamage(target)`: the dragon's team against the victim's (a
/// tame victim's root owner's team included), allies only with friendly fire.
fn teams_allow_damage(cx: &MobCtx<'_>, victim: EntityRef) -> bool {
    use crate::entity::index::IndexEntry;
    let dragon = crate::combat::sweep::team_of(cx.world.as_dyn(), IndexEntry::Entity(cx.id));
    let theirs = match victim {
        EntityRef::Player(player) => {
            crate::combat::sweep::team_of(cx.world.as_dyn(), IndexEntry::Player(player))
        }
        EntityRef::Stored(id) => {
            crate::combat::sweep::team_of(cx.world.as_dyn(), IndexEntry::Entity(id))
        }
    };
    cx.world.context_ref().teams.can_hurt_ids(dragon, theirs)
}

/// Writes the phase id to the synched `DATA_PHASE` when it changed (`setPhase` does it at
/// once in vanilla).
fn sync_phase(world: &mut dyn BlockWorld, id: i32, phase: super::phases::DragonPhase) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    if let Some(slot) = crate::entity::data::index(type_id, "DATA_PHASE") {
        let value = crate::entity::data::DataValue::Int(phase.id());
        if entity.base.data.get(slot) != Some(&value) {
            entity.base.data.set(slot, value);
        }
    }
}

/// Writes the body's final fields to the record (position, motion, rotation, health).
#[allow(clippy::float_cmp, reason = "vanilla compares the health exactly")]
fn write_body(world: &mut dyn BlockWorld, id: i32, body: &DragonBody, body_yaw: f32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    entity.base.pos = body.pos;
    entity.base.motion = body.motion;
    entity.base.yaw = body.yaw;
    entity.base.pitch = body.pitch;
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    mob.mob.body.body_yaw = body_yaw;
    let mut new_health = None;
    if mob.living.health != body.health {
        let max = mob.living.max_health();
        let health = body.health.clamp(0.0, max);
        mob.living.health = health;
        new_health = Some(health);
    }
    if let Some(health) = new_health
        && let Some(slot) = crate::entity::data::index(type_id, "DATA_HEALTH_ID")
    {
        entity
            .base
            .data
            .set(slot, crate::entity::data::DataValue::Float(health));
    }
    world.context().entities.moved(id);
}

/// Tend the beacon link: mend from the linked beacon first, then the search draw,
/// which happens on every call after that block, healing or not.
fn tend_beacon_link(
    world: &mut dyn BlockWorld,
    id: i32,
    body: &mut DragonBody,
    data: &mut EnderDragonData,
) {
    mend_from_linked_beacon(world, body, data);
    refresh_beacon_link(world, id, data);
}

/// Removal before healing, through the else branch: a vanished link is dropped and
/// never mends on the same call; a live one mends one health every tenth tick.
fn mend_from_linked_beacon(
    world: &mut dyn BlockWorld,
    body: &mut DragonBody,
    data: &mut EnderDragonData,
) {
    if let Some(linked) = data.nearest_crystal {
        let link_stale = world.context_ref().entities.get(linked).is_none();
        if link_stale {
            data.nearest_crystal = None;
        } else if body.tick_count % 10 == 0 && body.health < body.max_health {
            body.health += 1.0;
        }
    }
}

/// The search draw, then the scan of the widened box around the dragon: the nearest
/// beacon wins on a strict comparison (the first seen keeps a tie), and the link is
/// assigned even when the scan finds none.
fn refresh_beacon_link(world: &mut dyn BlockWorld, id: i32, data: &mut EnderDragonData) {
    if world.context().entity_random.next_int(10) != 0 {
        return;
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let mut search_bounds = entity.base.bounding_box();
    for (corner, extent) in search_bounds.iter_mut().enumerate() {
        *extent += if corner < 3 { -32.0 } else { 32.0 };
    }
    let dragon_at = entity.base.pos;
    let candidates = world
        .context_ref()
        .entities
        .entities_in(&search_bounds, |other| {
            crate::entity::static_entity::StaticKind::of_type(other.base.type_id)
                == Some(crate::entity::static_entity::StaticKind::EndCrystal)
        });
    let mut nearest_seen: Option<i32> = None;
    let mut best_gap = f64::MAX;
    for candidate in candidates {
        let Some(entity) = world.context_ref().entities.get(candidate) else {
            continue;
        };
        let gap = entity.base.pos.distance_squared(dragon_at);
        if gap < best_gap {
            best_gap = gap;
            nearest_seen = Some(candidate);
        }
    }
    data.nearest_crystal = nearest_seen;
}

/// The steering toward the phase's target (`aiStep`'s target block) and the move.
#[allow(
    clippy::suboptimal_flops,
    reason = "vanilla rounds each float operation separately, no fused multiply-add"
)]
fn steer(cx: &mut PhaseCx<'_>, phases: &super::phases::PhaseStates, target: Vec3, in_wall: bool) {
    let body = &mut *cx.body;
    let xdd = target.x - body.pos.x;
    let ydd = target.y - body.pos.y;
    let zdd = target.z - body.pos.z;
    let dist_to_target = xdd * xdd + ydd * ydd + zdd * zdd;
    let max = phases.fly_speed();
    let horizontal = (xdd * xdd + zdd * zdd).sqrt();
    let clamped_y = if horizontal > 0.0 {
        clamp_f64(ydd / horizontal, -f64::from(max), f64::from(max))
    } else {
        ydd
    };
    apply_vertical_push(&mut body.motion.y, clamped_y);
    body.yaw = wrap_degrees_f32(body.yaw);
    let aim = normalize(Vec3::new(xdd, ydd, zdd));
    let yaw_rad = body.yaw * DEG;
    let dir = normalize(Vec3::new(
        f64::from(mth_sin(f64::from(yaw_rad))),
        body.motion.y,
        -f64::from(mth_cos(f64::from(yaw_rad))),
    ));
    let dot = (dir.x * aim.x + dir.y * aim.y + dir.z * aim.z) as f32;
    // `Math.max(((float) dir.dot(aim) + 0.5F) / 1.5F, 0.0F)`.
    let dot = ((dot + 0.5) / 1.5).max(0.0);
    if xdd.abs() > 1.0e-5 || zdd.abs() > 1.0e-5 {
        let angle = crate::util::mth::atan2(xdd, zdd) as f32;
        let y_rot_d = wrap_degrees_f32(180.0 - angle * (180.0 / std::f32::consts::PI) - body.yaw);
        let y_rot_d = clamp_f32(y_rot_d, -50.0, 50.0);
        body.y_rot_a *= 0.8;
        body.y_rot_a += y_rot_d * phases.turn_speed(body.motion);
        body.yaw += body.y_rot_a * 0.1;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let span = (2.0 / (dist_to_target + 1.0)) as f32;
    let speed = 0.06 * (dot * span + (1.0 - span));
    move_relative(cx, speed, Vec3::new(0.0, 0.0, -1.0));
    // `move(MoverType.SELF, delta)` with `noPhysics`: the position moves by the motion and the
    // collision flags clear.
    // A dragon whose head, neck or body is inside a wall moves at 0.8 of its motion
    // (`scale(0.8F)`).
    let body = &mut *cx.body;
    let delta = if in_wall {
        let scale = f64::from(0.8_f32);
        Vec3::new(
            body.motion.x * scale,
            body.motion.y * scale,
            body.motion.z * scale,
        )
    } else {
        body.motion
    };
    body.pos = Vec3::new(
        body.pos.x + delta.x,
        body.pos.y + delta.y,
        body.pos.z + delta.z,
    );
    let actual = normalize(body.motion);
    let slide = 0.8 + 0.15 * (actual.x * dir.x + actual.y * dir.y + actual.z * dir.z + 1.0) / 2.0;
    body.motion = Vec3::new(
        body.motion.x * slide,
        body.motion.y * f64::from(0.91_f32),
        body.motion.z * slide,
    );
}

/// The vertical push toward the phase's target: `ydd * 0.01` in 26.3, ten times stronger
/// (`ydd * 0.1`, through `addDeltaMovement`) in 26.4.
pub(super) fn vertical_push(clamped_y: f64) -> f64 {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        clamped_y * 0.1
    } else {
        clamped_y * 0.01
    }
}

/// Adds the vertical push to `motion_y`. Both versions refuse a non-finite result: 26.4's
/// `addDeltaMovement` refuses a non-finite momentum, and 26.3's
/// `setDeltaMovement(getDeltaMovement().add(...))` refuses a non-finite vector.
pub(super) fn apply_vertical_push(motion_y: &mut f64, clamped_y: f64) {
    let next = *motion_y + vertical_push(clamped_y);
    if next.is_finite() {
        *motion_y = next;
    }
}

/// `Entity.moveRelative(speed, input)`.
fn move_relative(cx: &mut PhaseCx<'_>, speed: f32, input: Vec3) {
    let length = input.x * input.x + input.y * input.y + input.z * input.z;
    if length < 1.0e-7 {
        return;
    }
    let movement = if length > 1.0 {
        let unit = normalize(input);
        Vec3::new(
            unit.x * f64::from(speed),
            unit.y * f64::from(speed),
            unit.z * f64::from(speed),
        )
    } else {
        Vec3::new(
            input.x * f64::from(speed),
            input.y * f64::from(speed),
            input.z * f64::from(speed),
        )
    };
    let yaw = cx.body.yaw;
    let sin = mth_sin(f64::from(yaw * DEG));
    let cos = mth_cos(f64::from(yaw * DEG));
    let delta = Vec3::new(
        movement.x * f64::from(cos) - movement.z * f64::from(sin),
        movement.y,
        movement.z * f64::from(cos) + movement.x * f64::from(sin),
    );
    cx.body.motion = Vec3::new(
        cx.body.motion.x + delta.x,
        cx.body.motion.y + delta.y,
        cx.body.motion.z + delta.z,
    );
}

/// `checkWalls(level, bb)`: every non-air block of the box that is not dragon-transparent is
/// destroyed (no drops) when mob griefing is on and it is not dragon-immune, else the box hit a
/// wall. Returns whether it hit a wall.
fn check_walls(world: &mut dyn BlockWorld, bounds: &[f64; 6]) -> bool {
    let (x0, y0, z0) = (
        mth_floor_double(bounds[0]),
        mth_floor_double(bounds[1]),
        mth_floor_double(bounds[2]),
    );
    let (x1, y1, z1) = (
        mth_floor_double(bounds[3]),
        mth_floor_double(bounds[4]),
        mth_floor_double(bounds[5]),
    );
    let mut hit_wall = false;
    let mut destroyed = false;
    let mob_griefing = world.context_ref().rules.mob_griefing;
    for x in x0..=x1 {
        for y in y0..=y1 {
            for z in z0..=z1 {
                let pos = plank_types::BlockPos::new(x, y, z);
                let state = world.state(pos);
                if plank_data::blocks::is_air(state)
                    || crate::blocks::families::state::in_static_tag(
                        state,
                        "minecraft:dragon_transparent",
                    )
                {
                    continue;
                }
                if mob_griefing
                    && !crate::blocks::families::state::in_static_tag(
                        state,
                        "minecraft:dragon_immune",
                    )
                {
                    destroyed |= crate::world::set_block(
                        world,
                        pos,
                        0,
                        crate::world::flags::UpdateFlags::ALL,
                        crate::world::flags::UPDATE_LIMIT,
                    );
                } else {
                    hit_wall = true;
                }
            }
        }
    }
    if destroyed {
        let (x, y, z) = {
            let random = &mut world.context().entity_random;
            (
                x0 + random.next_int(x1 - x0 + 1),
                y0 + random.next_int(y1 - y0 + 1),
                z0 + random.next_int(z1 - z0 + 1),
            )
        };
        world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::LevelEvent {
                event: 2008,
                pos: plank_types::BlockPos::new(x, y, z),
                data: 0,
            });
    }
    hit_wall
}
