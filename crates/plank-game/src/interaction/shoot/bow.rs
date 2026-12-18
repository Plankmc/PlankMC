//! Bows (M10b design B33; X1 S5) and the shot every projectile weapon shares
//! (`ProjectileWeaponItem.shoot`): the arrow records, Multishot's angles, durability.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::Vec3;

use super::ammo::{self, item_value};
use super::{Archer, EYE_OFFSET, fresh_projectile, kind_mut, sound_at};
use crate::entity::Entity;
use crate::entity::events::EntityEvent;
use crate::entity::projectile::shoot::{
    self as projectile_shoot, shoot_from_rotation, spawn_projectile,
};
use crate::entity::projectile::{Pickup, ProjectileKind};
use crate::interaction::clip::view_vector;
use crate::interaction::item_use::LONG_USE;
use crate::inventory::durability::{Durability, hurt_and_break};
use crate::living::damage::break_event;
use crate::living::{LivingCtx, LivingState};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// The bow's shoot sound.
const SHOOT_SOUND: &str = "minecraft:entity.arrow.shoot";
/// The crossbow's shoot sound (before each projectile).
const CROSSBOW_SHOOT_SOUND: &str = "minecraft:item.crossbow.shoot";
/// The hit sound of a crossbow's arrows.
pub(super) const CROSSBOW_HIT_SOUND: &str = "minecraft:item.crossbow.hit";
/// The lowest power a bow shoots with.
const MIN_POWER: f32 = 0.1;
/// The offset below the eyes of a crossbow's firework (`getEyeY() - 0.15F`).
const FIREWORK_EYE_OFFSET: f32 = 0.15;

/// `BowItem.getPowerForTime(ticks)`: `t = ticks / 20`, `(t² + 2t) / 3` in floats, capped at 1.
#[allow(
    clippy::cast_precision_loss,
    reason = "vanilla's int to float of the use ticks"
)]
pub fn power_for_time(ticks: i32) -> f32 {
    let t = ticks as f32 / 20.0;
    let power = (t * t + t * 2.0) / 3.0;
    power.min(1.0)
}

/// `BowItem.releaseUsing` (see [`super::release_bow`]): a player with ammunition, the power
/// at least 0.1; the drawn arrows shot from the rotation at `power × 3` (crit at power 1),
/// the bow's durability stored back, then the shoot sound.
pub(super) fn release(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    if !ctx.is_player() {
        return;
    }
    let Some(source) = ammo::find_ammunition(ctx, stack) else {
        return;
    };
    let power = power_for_time(LONG_USE - remaining);
    if power < MIN_POWER {
        return;
    }
    let slot = state.use_state.slot();
    let projectiles = ammo::draw(ctx, stack, source);
    let archer = super::Archer::of_ctx(ctx);
    let mut weapon = ctx.equipment(slot).clone();
    if !weapon.is_same_item(stack) {
        weapon = stack.clone();
    }
    if !projectiles.is_empty() {
        let mut random = ctx.world().context().random.clone();
        let broke = shoot(
            ctx.world(),
            &archer,
            &mut weapon,
            &projectiles,
            &Shot {
                kind: WeaponKind::Bow,
                power: power * 3.0,
                uncertainty: 1.0,
                crit: power >= 1.0,
                target: None,
                source: SoundSource::Players,
            },
            &mut random,
        );
        ctx.world().context().random = random;
        store_weapon(state, ctx, slot, weapon, broke);
        let player = ctx.entity_id();
        ctx.world()
            .context()
            .award
            .award(player, crate::stat::StatKind::Used, "minecraft:bow", 1);
    }
    let pitch = {
        let random = &mut ctx.world().context().random;
        1.0 / (random.next_float() * 0.4 + 1.2) + power * 0.5
    };
    sound_at(
        ctx.world(),
        SHOOT_SOUND,
        SoundSource::Players,
        archer.feet,
        1.0,
        pitch,
    );
}

/// Stores a weapon a shot wore back into its hand (and the use state), with the hand's break
/// event when it broke. The event goes through the entity outbox, after the arrows' spawns
/// and before the shoot sound (Paper's order: spawn, break event, sound).
pub(super) fn store_weapon(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    slot: EquipmentSlot,
    weapon: ItemStack,
    broke: bool,
) {
    if broke {
        let id = ctx.entity_id();
        ctx.world()
            .context()
            .events
            .entities
            .push(EntityEvent::EntityEvent {
                id,
                event: break_event(slot),
            });
    }
    if &weapon != ctx.equipment(slot) {
        if !weapon.is_empty() {
            state.use_state.item = weapon.clone();
        }
        ctx.set_equipment(slot, weapon);
    }
}

/// Which weapon shoots (`shootProjectile` and `createProjectile` differ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WeaponKind {
    /// A bow: `shootFromRotation` with the yaw turned by the angle; no sound per arrow.
    Bow,
    /// A crossbow: the view turned around the up vector, `shoot`, the shoot sound before
    /// each projectile; crossbow arrows, fireworks at eye − 0.15.
    Crossbow,
}

/// One weapon shot's parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Shot {
    /// The weapon kind.
    pub kind: WeaponKind,
    /// The power (speed).
    pub power: f32,
    /// The uncertainty.
    pub uncertainty: f32,
    /// The arrows crit.
    pub crit: bool,
    /// A mob's target (`targetOverride`): the point a third of its height up (M11c1 SK).
    pub target: Option<Vec3>,
    /// The shooter's sound source (PLAYERS for a player, HOSTILE for a monster).
    pub source: SoundSource,
}

/// `ProjectileWeaponItem.shoot(level, shooter, hand, weapon, projectiles, power,
/// uncertainty, crit, null)`: Multishot's angles (`projectile_spread`: `2 × spread / (n − 1)`
/// apart, centre first, then alternating sides: 0, −10°, +10°), each projectile made, shot
/// and spawned with its ammunition's and the weapon's `projectile_spawned` effects, then
/// `durability_use` points of the weapon (1, 3 for a firework; Unbreaking from `random`,
/// spared with infinite materials); a weapon that breaks stops the volley. Returns whether
/// the weapon broke.
pub(super) fn shoot(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    weapon: &mut ItemStack,
    projectiles: &[ItemStack],
    shot: &Shot,
    random: &mut dyn RandomSource,
) -> bool {
    let max_angle = item_value(weapon, weapon, "projectile_spread", 0.0);
    let (step, offset) = spread_steps(projectiles.len(), max_angle);
    let mut direction = 1.0_f32;
    for (index, ammunition) in projectiles.iter().enumerate() {
        if ammunition.is_empty() {
            continue;
        }
        let angle = angle_of(index, step, offset, direction);
        direction = -direction;
        if let Some(entity) = create(world, archer, weapon, ammunition, shot) {
            launch(world, archer, entity, index, angle, shot);
        }
        let use_points = if ammo::is_firework(ammunition) { 3 } else { 1 };
        if hurt_and_break(weapon, use_points, archer.infinite, random) == Durability::Broke
            || weapon.is_empty()
        {
            return true;
        }
    }
    false
}

/// The angle step and the starting offset of `count` projectiles over `max_angle`
/// (`ProjectileWeaponItem.shoot`).
#[allow(
    clippy::cast_precision_loss,
    reason = "vanilla's int to float of the projectile count"
)]
pub(super) fn spread_steps(count: usize, max_angle: f32) -> (f32, f32) {
    let step = if count <= 1 {
        0.0
    } else {
        2.0 * max_angle / (count - 1) as f32
    };
    let offset = ((count.saturating_sub(1)) % 2) as f32 * step / 2.0;
    (step, offset)
}

/// The angle of projectile `index` (`offset + direction × ((index + 1) / 2) × step`).
#[allow(
    clippy::cast_precision_loss,
    reason = "vanilla's int to float of the half index"
)]
pub(super) fn angle_of(index: usize, step: f32, offset: f32, direction: f32) -> f32 {
    offset + direction * index.div_ceil(2) as f32 * step
}

/// `createProjectile`: a crossbow's firework (`new FireworkRocketEntity(level, ammo,
/// shooter, x, eyeY − 0.15, z, true)`), else an arrow (`ArrowItem.createArrow`) with the
/// crit flag, and for a crossbow its hit sound.
fn create(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    weapon: &ItemStack,
    ammunition: &ItemStack,
    shot: &Shot,
) -> Option<Entity> {
    if shot.kind == WeaponKind::Crossbow && ammo::is_firework(ammunition) {
        let pos = archer.spawn_point(FIREWORK_EYE_OFFSET);
        return Some(crate::entity::projectile::firework::new_rocket(
            world,
            pos,
            ammunition,
            Some(archer.uuid),
            true,
        ));
    }
    let mut entity = new_arrow(world, archer, Some(weapon), ammunition)?;
    if let Some(arrow) = kind_mut(&mut entity).and_then(ProjectileKind::arrow_mut) {
        arrow.crit = shot.crit;
        if shot.kind == WeaponKind::Crossbow {
            arrow.sound_event = Some(CROSSBOW_HIT_SOUND.to_owned());
        }
    }
    Some(entity)
}

/// `new Arrow(level, shooter, ammunition.copyWithCount(1), weapon)` (a spectral arrow for
/// `minecraft:spectral_arrow`): at `(x, eye − 0.1f, z)`, owned by the shooter; the pickup
/// stack without `intangible_projectile`, which makes the arrow `CREATIVE_ONLY`, else a
/// player's arrow is `ALLOWED`; the weapon kept, Piercing's level from it.
pub(crate) fn new_arrow(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    weapon: Option<&ItemStack>,
    ammunition: &ItemStack,
) -> Option<Entity> {
    let name = if ammunition.item().name() == "minecraft:spectral_arrow" {
        "minecraft:spectral_arrow"
    } else {
        "minecraft:arrow"
    };
    let mut entity = fresh_projectile(world, name, archer.spawn_point(EYE_OFFSET), archer.uuid)?;
    let arrow = kind_mut(&mut entity).and_then(ProjectileKind::arrow_mut)?;
    let mut item = ammunition.copy_with_count(1);
    let intangible = item.has(plank_items::ComponentType::INTANGIBLE_PROJECTILE);
    item.remove(plank_items::ComponentType::INTANGIBLE_PROJECTILE);
    arrow.item = item;
    arrow.pickup = if intangible {
        Pickup::CreativeOnly
    } else if archer.mob {
        Pickup::Disallowed
    } else {
        Pickup::Allowed
    };
    if let Some(weapon) = weapon.filter(|weapon| !weapon.is_empty()) {
        arrow.pierce_level = ammo::piercing(weapon, ammunition);
        arrow.weapon = Some(weapon.clone());
    }
    Some(entity)
}

/// `shootProjectile` then `Projectile.spawnProjectile`: a bow's arrow from the rotation (the
/// yaw turned by `angle`, the known movement added); a crossbow's projectile along the view
/// turned by `angle` around the up vector, then `item.crossbow.shoot` (the shooter's sound
/// source PLAYERS, volume 1, pitch 1 for the first projectile, then `1 / (r × 0.5 + 1.8) +
/// 0.63` / `+ 0.43` from the entity random); then the spawn.
fn launch(
    world: &mut dyn BlockWorld,
    archer: &Archer,
    mut entity: Entity,
    index: usize,
    angle: f32,
    shot: &Shot,
) {
    let ammunition = projectile_stack(&entity);
    let weapon = match &entity.kind {
        crate::entity::EntityKind::Projectile(projectile) => projectile
            .kind
            .arrow()
            .and_then(|arrow| arrow.weapon.clone()),
        _ => None,
    };
    match shot.kind {
        WeaponKind::Bow => shoot_from_rotation(
            &mut entity.base,
            &mut world.context().entity_random,
            &archer.shooter(),
            archer.pitch,
            archer.yaw + angle,
            0.0,
            shot.power,
            shot.uncertainty,
        ),
        WeaponKind::Crossbow => {
            let direction = match shot.target {
                Some(target) => {
                    let (xd, zd) = (target.x - archer.feet.x, target.z - archer.feet.z);
                    let distance = xd.hypot(zd);
                    let yd = target.y - entity.base.pos.y + distance * f64::from(0.2_f32);
                    mob_shot_vector(Vec3::new(xd, yd, zd), archer.pitch, archer.yaw, angle)
                }
                None => crossbow_direction(archer.pitch, archer.yaw, angle),
            };
            projectile_shoot::shoot(
                &mut entity.base,
                &mut world.context().entity_random,
                direction,
                shot.power,
                shot.uncertainty,
            );
            let pitch = shot_pitch(&mut world.context().entity_random, index);
            sound_at(
                world,
                CROSSBOW_SHOOT_SOUND,
                shot.source,
                archer.feet,
                1.0,
                pitch,
            );
        }
    }
    spawn_projectile(world, entity, weapon.as_ref(), Some(&ammunition));
}

/// The stack a fresh projectile record was made from (its `projectile_spawned` effects).
fn projectile_stack(entity: &Entity) -> ItemStack {
    match &entity.kind {
        crate::entity::EntityKind::Projectile(projectile) => match &projectile.kind {
            ProjectileKind::FireworkRocket(rocket) => rocket.stack.clone(),
            kind => kind
                .arrow()
                .map_or(ItemStack::EMPTY, |arrow| arrow.item.clone()),
        },
        _ => ItemStack::EMPTY,
    }
}

/// `CrossbowItem.getShotPitch(random, index)`: 1 for the first projectile, then
/// `1 / (r × 0.5 + 1.8)` plus 0.63 for odd indices and 0.43 for even ones.
fn shot_pitch(random: &mut crate::util::java_random::JavaRandom, index: usize) -> f32 {
    if index == 0 {
        return 1.0;
    }
    let high = index % 2 == 1;
    1.0 / (random.next_float() * 0.5 + 1.8) + if high { 0.63 } else { 0.43 }
}

/// The crossbow's shot direction: the view vector turned by `angle` degrees around the up
/// vector (`calculateViewVector(pitch − 90, yaw)`), as JOML's quaternion rotation in floats.
#[allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "the vectors are JOML floats; JOML's quaternion names"
)]
pub(super) fn crossbow_direction(pitch: f32, yaw: f32, angle: f32) -> Vec3 {
    let view = view_vector(pitch, yaw);
    let (x, y, z) = (view.x as f32, view.y as f32, view.z as f32);
    if angle == 0.0 {
        return Vec3::new(f64::from(x), f64::from(y), f64::from(z));
    }
    let up = view_vector(pitch - 90.0, yaw);
    let radians = angle * (std::f64::consts::PI / 180.0) as f32;
    let half = radians * 0.5;
    let s = half.sin();
    let (qx, qy, qz, qw) = (
        up.x as f32 * s,
        up.y as f32 * s,
        up.z as f32 * s,
        half.cos(),
    );
    let (xx, yy, zz, ww) = (qx * qx, qy * qy, qz * qz, qw * qw);
    let (xy, xz, yz) = (qx * qy, qx * qz, qy * qz);
    let (xw, yw, zw) = (qx * qw, qy * qw, qz * qw);
    let k = 1.0 / (xx + yy + zz + ww);
    let rx = ((xx - yy - zz + ww) * k)
        .mul_add(x, (2.0 * (xy - zw) * k).mul_add(y, 2.0 * (xz + yw) * k * z));
    let ry = (2.0 * (xy + zw) * k).mul_add(
        x,
        ((yy - xx - zz + ww) * k).mul_add(y, 2.0 * (yz - xw) * k * z),
    );
    let rz = (2.0 * (xz - yw) * k).mul_add(
        x,
        (2.0 * (yz + xw) * k).mul_add(y, (zz - xx - yy + ww) * k * z),
    );
    Vec3::new(f64::from(rx), f64::from(ry), f64::from(rz))
}

/// `CrossbowItem.getProjectileShotVector(body, toTarget, angle)` (a mob's aimed shot): the
/// direction to the target normalised in floats, turned by `angle` degrees around the axis
/// that is the direction turned a quarter around its right vector (the body's up vector when
/// the target is straight above or below).
#[allow(
    clippy::cast_possible_truncation,
    reason = "JOML's Vector3f works in floats"
)]
pub(crate) fn mob_shot_vector(to_target: Vec3, pitch: f32, yaw: f32, angle: f32) -> Vec3 {
    let (x, y, z) = (to_target.x as f32, to_target.y as f32, to_target.z as f32);
    let scale = 1.0 / (x * x + y * y + z * z).sqrt();
    let view = [x * scale, y * scale, z * scale];
    // `view × (0, 1, 0)`.
    let mut right = [-view[2], 0.0, view[0]];
    if right[0] * right[0] + right[1] * right[1] + right[2] * right[2] <= 1.0e-7 {
        let up = view_vector(pitch - 90.0, yaw);
        let up = [up.x as f32, up.y as f32, up.z as f32];
        right = [
            view[1] * up[2] - view[2] * up[1],
            view[2] * up[0] - view[0] * up[2],
            view[0] * up[1] - view[1] * up[0],
        ];
    }
    let axis = rotate_axis(view, std::f32::consts::FRAC_PI_2, right);
    let turned = rotate_axis(view, angle * (std::f64::consts::PI / 180.0) as f32, axis);
    Vec3::new(
        f64::from(turned[0]),
        f64::from(turned[1]),
        f64::from(turned[2]),
    )
}

/// JOML's `Vector3f.rotateAxis(angle, ax, ay, az)`: the unit axis cases turn around one
/// axis, the general case through the quaternion of the half angle (`cosFromSin`'s sign rule).
fn rotate_axis(v: [f32; 3], angle: f32, axis: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = v;
    let [ax, ay, az] = axis;
    let one = |a: f32| a.abs().to_bits() == 1.0_f32.to_bits();
    let sin_cos = |a: f32| {
        let sin = a.sin();
        (sin, cos_from_sin(sin, a))
    };
    if ay == 0.0 && az == 0.0 && one(ax) {
        let (sin, cos) = sin_cos(ax * angle);
        return [x, y * cos - z * sin, y * sin + z * cos];
    }
    if ax == 0.0 && az == 0.0 && one(ay) {
        let (sin, cos) = sin_cos(ay * angle);
        return [cos * x + sin * z, y, -sin * x + cos * z];
    }
    if ax == 0.0 && ay == 0.0 && one(az) {
        let (sin, cos) = sin_cos(az * angle);
        return [x * cos - y * sin, x * sin + y * cos, z];
    }
    let half = angle * 0.5;
    let sin = half.sin();
    let (qx, qy, qz) = (ax * sin, ay * sin, az * sin);
    let qw = cos_from_sin(sin, half);
    let (w2, x2, y2, z2) = (qw * qw, qx * qx, qy * qy, qz * qz);
    let (zw, xy, xz, yw, yz, xw) = (qz * qw, qx * qy, qx * qz, qy * qw, qy * qz, qx * qw);
    [
        (w2 + x2 - z2 - y2) * x + (-zw + xy - zw + xy) * y + (yw + xz + xz + yw) * z,
        (xy + zw + zw + xy) * x + (y2 - z2 + w2 - x2) * y + (yz + yz - xw - xw) * z,
        (xz - yw + xz - yw) * x + (yz + yz + xw + xw) * y + (z2 - y2 - x2 + w2) * z,
    ]
}

/// JOML's `Math.cosFromSin(sin, angle)`: `√(1 − sin²)` with the cosine's sign at `angle`.
fn cos_from_sin(sin: f32, angle: f32) -> f32 {
    use std::f32::consts::{FRAC_PI_2, PI, TAU};
    let cos = (1.0 - sin * sin).sqrt();
    let a = angle + FRAC_PI_2;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "JOML's (int) cast of the turn count"
    )]
    let mut b = a - ((a / TAU) as i32) as f32 * TAU;
    if b < 0.0 {
        b += TAU;
    }
    if b >= PI { -cos } else { cos }
}
