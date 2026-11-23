//! The melee resolver (M10 design D37, CB §1.4–§1.6): a pure function from an attacker and a
//! target snapshot to the ordered effects of `Player.attack` (damage, source, the strength
//! scale, the sprint knockback sound, critical hits, the sweep, the hurt, the extra knockback,
//! sounds, `animate`, post-attack effects, durability, damage indicator particles,
//! exhaustion), which the application applies (`game/combat/apply.rs`).
//!
//! The list reads in vanilla's order. Everything after the [`AttackEffect::Hurt`] runs only
//! when that hurt went through, except [`AttackEffect::NoDamage`], which runs only when it did
//! not (the victim refused it: pvp off, a creative victim, its invulnerability window).
//!
//! What the resolver cannot know is left to the application: the sweep victims and their
//! hurts (the level's entity query, D37), the attacker's `sweeping_damage_ratio` and height,
//! the damage dealt (the victim's health before and after the hurt) and the random draws of
//! the post-attack effects.
//!
//! Not in M10: the deflect of redirectable projectiles and the item bonus (the mace), both
//! M10b; statistics (`damage_dealt`, D4); teams (allies are never skipped). Static targets
//! (D38) and every target that is not a player yield nothing: the application adds the armor
//! stand's wobble (CI).

use plank_data::shapes::Aabb;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::Vec3;

use crate::enchant;
use crate::entity::EntityRef;
use crate::entity::item::{mth_cos, mth_sin};
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;

/// What the resolver reads about the attacking player.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the attacker"
)]
pub struct AttackerSnapshot {
    /// The player's entity id.
    pub id: i32,
    /// Feet position.
    pub pos: Vec3,
    /// Yaw.
    pub yaw: f32,
    /// The main-hand stack.
    pub weapon: ItemStack,
    /// `attack_damage`.
    pub attack_damage: f64,
    /// `attack_knockback`.
    pub attack_knockback: f64,
    /// The attack strength scale (`getAttackStrengthScale(0.5)`).
    pub strength: f32,
    /// The fall distance (critical hits).
    pub fall_distance: f64,
    /// On the ground.
    pub on_ground: bool,
    /// Climbing.
    pub on_climbable: bool,
    /// In water.
    pub in_water: bool,
    /// Blind.
    pub blind: bool,
    /// A passenger.
    pub passenger: bool,
    /// Sprinting.
    pub sprinting: bool,
    /// The known lateral speed squared (the sweep predicate).
    pub known_lateral_speed_sqr: f64,
    /// `movement_speed`.
    pub movement_speed: f64,
}

/// What the resolver reads about the target.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetSnapshot {
    /// The target.
    pub target: EntityRef,
    /// Its box.
    pub bounding_box: Aabb,
    /// A living target (players in M10).
    pub living: bool,
    /// Attackable (static entities are, and nothing happens: D38).
    pub attackable: bool,
}

/// One ordered effect of an attack.
#[derive(Debug, Clone, PartialEq)]
pub enum AttackEffect {
    /// Hurt `target` with `source` for `amount` (through the pipeline, D23). The application
    /// remembers the target's health and motion first; the effects after it run only when the
    /// hurt went through.
    Hurt {
        /// The victim.
        target: EntityRef,
        /// The source.
        source: DamageSource,
        /// The amount.
        amount: f32,
    },
    /// A sound at the attacker (`player.attack.*`), Paper's fan-out: to every player in range
    /// but the attacker through the level, then to the attacker directly.
    Sound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
    },
    /// `animate` of the target (1 critical, 2 magic) to the attacker and its trackers.
    Animate {
        /// The target.
        target: EntityRef,
        /// The action.
        action: u8,
    },
    /// Knockback of `target` along `(x, z)` with `strength` (the extra knockback,
    /// `LivingEntity.knockback`).
    Knockback {
        /// The victim.
        target: EntityRef,
        /// Strength.
        strength: f64,
        /// Direction x.
        x: f64,
        /// Direction z.
        z: f64,
    },
    /// The attacker's motion × (0.6, 1, 0.6) and the end of its sprint (Paper's
    /// `disable-sprint-interruption-on-attack` is false by default), after an extra knockback.
    AttackerSlowdown,
    /// A player victim marked hurt gets its motion in one direct `set_entity_motion`, the mark
    /// is cleared and the motion it had before the attack comes back.
    SyncVictimMotion {
        /// The victim.
        target: EntityRef,
    },
    /// The sweep's victims (`doSweepAttack`, after its sound): every player found by
    /// [`super::sweep::victims`] around `target_box` is hurt with `source` for the enchanted
    /// `1 + sweeping_damage_ratio × base` times `strength` and, when hurt, knocked back 0.4
    /// along `(x, z)` and given the post-attack effects.
    Sweep {
        /// The main target.
        target: EntityRef,
        /// The main target's box.
        target_box: Aabb,
        /// The damage after the strength scale (no critical: a critical never sweeps).
        base: f32,
        /// The strength scale.
        strength: f32,
        /// The source.
        source: DamageSource,
        /// Knockback direction x.
        x: f64,
        /// Knockback direction z.
        z: f64,
    },
    /// One `sweep_attack` particle at `(x + dx, y + 0.5 h, z + dz)` of the attacker, count 0,
    /// offsets `(dx, 0, dz)`, speed 0.
    SweepParticle {
        /// `−sin(yaw)`.
        dx: f64,
        /// `cos(yaw)`.
        dz: f64,
    },
    /// `EnchantmentHelper.doPostAttackEffects` for `target`: the victim's equipment (Thorns),
    /// then the attacker's weapon (Fire Aspect).
    PostAttack {
        /// The victim.
        target: EntityRef,
        /// The source.
        source: DamageSource,
    },
    /// `postHurtEnemy`: the main hand loses `weapon.item_damage_per_attack` durability (the
    /// break event 47 when it breaks).
    WeaponDamage {
        /// The durability.
        amount: i32,
    },
    /// `damage_indicator` particles at `pos`, `⌊dealt × 0.5⌋` of them when the health the
    /// target lost in the hurt is above 2; spread (0.1, 0, 0.1), speed 0.2.
    DamageIndicators {
        /// The target.
        target: EntityRef,
        /// The target's mid-height.
        pos: Vec3,
    },
    /// The attacker's exhaustion.
    Exhaustion(f32),
    /// The attack did nothing (`attack.nodamage`), when the hurt did not go through.
    NoDamage,
}

/// Spigot's `hunger.combat-exhaustion`.
pub const COMBAT_EXHAUSTION: f32 = 0.1;
/// The sweep's knockback strength.
pub const SWEEP_KNOCKBACK: f64 = 0.4;
/// The extra knockback a sprint adds.
const SPRINT_KNOCKBACK: f32 = 0.5;
/// `(float) (Math.PI / 180.0)`.
const DEGREES_TO_RADIANS: f32 = std::f32::consts::PI / 180.0;

/// The attack sounds (`minecraft:sound_event` keys).
pub mod sounds {
    /// Sprint knockback.
    pub const KNOCKBACK: &str = "minecraft:entity.player.attack.knockback";
    /// The sweep.
    pub const SWEEP: &str = "minecraft:entity.player.attack.sweep";
    /// A critical hit.
    pub const CRIT: &str = "minecraft:entity.player.attack.crit";
    /// A full-strength hit.
    pub const STRONG: &str = "minecraft:entity.player.attack.strong";
    /// A weak hit.
    pub const WEAK: &str = "minecraft:entity.player.attack.weak";
    /// A refused hit.
    pub const NODAMAGE: &str = "minecraft:entity.player.attack.nodamage";
}

/// The `minecraft:sound_event` id of `name`.
pub fn sound_id(name: &str) -> Option<u32> {
    plank_data::registry::static_registry("minecraft:sound_event")?.id_of(name)
}

/// The sound of a hit that neither crits nor sweeps: `attack.strong` above 0.9 strength,
/// `attack.weak` otherwise (also the armor stand's sound, D38).
pub fn strength_sound(strength: f32) -> Option<u32> {
    sound_id(if strength > 0.9 {
        sounds::STRONG
    } else {
        sounds::WEAK
    })
}

/// The melee source of `attacker`: the weapon's `damage_type` component, else
/// `player_attack`, with the attacker as direct and causing entity.
pub fn damage_source(attacker: &AttackerSnapshot) -> DamageSource {
    let kind = match attacker.weapon.get(ComponentType::DAMAGE_TYPE) {
        Some(ComponentValue::Ref(id)) => {
            plank_items::registry::entry_of("minecraft:damage_type", *id)
                .unwrap_or("minecraft:player_attack")
        }
        _ => "minecraft:player_attack",
    };
    let me = EntityRef::Player(attacker.id);
    DamageSource {
        kind: kind.to_owned(),
        direct: Some(me),
        causing: Some(me),
        position: None,
    }
}

/// `Player.canCriticalAttack`: falling (any positive fall distance), not on the ground, not
/// climbing, not in water, not blind, not a passenger, a living target, not sprinting.
pub fn can_critical_attack(attacker: &AttackerSnapshot, target: &TargetSnapshot) -> bool {
    attacker.fall_distance > 0.0
        && !attacker.on_ground
        && !attacker.on_climbable
        && !attacker.in_water
        && !attacker.blind
        && !attacker.passenger
        && target.living
        && !attacker.sprinting
}

/// `Player.isSweepAttack` once strength, critical and sprint are settled: on the ground, the
/// known lateral speed² below `(2.5 × movement speed)²`, a sword in the main hand.
pub fn sweeps(attacker: &AttackerSnapshot) -> bool {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's `getSpeed` is a float"
    )]
    let speed = f64::from(attacker.movement_speed as f32) * 2.5;
    attacker.on_ground
        && attacker.known_lateral_speed_sqr < speed * speed
        && in_item_tag(&attacker.weapon, "minecraft:swords")
}

/// Whether `stack`'s item is in the item tag `tag`.
fn in_item_tag(stack: &ItemStack, tag: &str) -> bool {
    !stack.is_empty()
        && plank_data::tags::registry_tag("minecraft:item", tag)
            .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// `(sin(yaw), −cos(yaw))` through vanilla's sine table: the direction an attack pushes.
pub fn yaw_direction(yaw: f32) -> (f64, f64) {
    let radians = yaw * DEGREES_TO_RADIANS;
    (f64::from(mth_sin(radians)), -f64::from(mth_cos(radians)))
}

/// The durability a hit costs `weapon` (`weapon.item_damage_per_attack`; `None` without the
/// component: `hurtEnemy` returns false and nothing is lost).
pub fn weapon_damage(weapon: &ItemStack) -> Option<i32> {
    if weapon.is_empty() {
        return None;
    }
    match weapon.get(ComponentType::WEAPON) {
        Some(ComponentValue::Weapon(component)) => Some(component.item_damage_per_attack),
        _ => None,
    }
}

/// The point at half the height of `bounding_box`, centred laterally (`getX`, `getY(0.5)`,
/// `getZ`); the height is the entity's float dimension (S16: `y + 0.9f`).
fn mid_height(bounding_box: &Aabb) -> Vec3 {
    Vec3::new(
        f64::midpoint(bounding_box[0], bounding_box[3]),
        bounding_box[1] + float_height(bounding_box) * 0.5,
        f64::midpoint(bounding_box[2], bounding_box[5]),
    )
}

/// The height of `bounding_box` as the float dimension it came from (`getBbHeight`).
pub fn float_height(bounding_box: &Aabb) -> f64 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "entity dimensions are floats"
    )]
    let height = (bounding_box[4] - bounding_box[1]) as f32;
    f64::from(height)
}

/// The extra knockback's strength: `getKnockback` (`attack_knockback` through the weapon's
/// knockback effects, halved) plus 0.5 for a sprint knockback.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla reads the attribute as a float"
)]
fn extra_knockback(
    attacker: &AttackerSnapshot,
    victim: EntityRef,
    source: &DamageSource,
    sprint_knockback: bool,
    random: &mut JavaRandom,
) -> f32 {
    let knockback = enchant::modify_knockback(
        &attacker.weapon,
        Some(victim),
        source,
        attacker.attack_knockback as f32,
        random,
    ) / 2.0;
    if sprint_knockback {
        knockback + SPRINT_KNOCKBACK
    } else {
        knockback
    }
}

/// `Player.attack(target)` as ordered effects (see the module documentation). `random` draws
/// the enchantment value effects (none of vanilla's damage or knockback effects draws).
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla reads the attributes as floats"
)]
pub fn attack(
    attacker: &AttackerSnapshot,
    target: &TargetSnapshot,
    random: &mut JavaRandom,
) -> Vec<AttackEffect> {
    let mut out = Vec::new();
    // D38: static targets accept the attack and nothing happens; M10 simulates players only.
    if !target.attackable || !target.living || !target.target.is_player() {
        return out;
    }
    let victim = target.target;
    let weapon = &attacker.weapon;
    let source = damage_source(attacker);
    let mut base = attacker.attack_damage as f32;
    let strength = attacker.strength;
    let enchanted = enchant::modify_damage(weapon, Some(victim), &source, base, random);
    let magic = (enchanted - base) * strength;
    base *= 0.2 + strength * strength * 0.8;
    if !(base > 0.0 || magic > 0.0) {
        return out;
    }
    let full = strength > 0.9;
    let sprint_knockback = attacker.sprinting && full;
    let sound = |out: &mut Vec<AttackEffect>, name: &str| {
        if let Some(sound) = sound_id(name) {
            out.push(AttackEffect::Sound { sound });
        }
    };
    if sprint_knockback {
        sound(&mut out, sounds::KNOCKBACK);
    }
    let critical = full && can_critical_attack(attacker, target);
    if critical {
        base *= 1.5;
    }
    let total = base + magic;
    let sweep = full && !critical && !sprint_knockback && sweeps(attacker);
    out.push(AttackEffect::Hurt {
        target: victim,
        source: source.clone(),
        amount: total,
    });
    // The extra knockback (`causeExtraKnockback`).
    let knockback = extra_knockback(attacker, victim, &source, sprint_knockback, random);
    let (x, z) = yaw_direction(attacker.yaw);
    if knockback > 0.0 {
        out.push(AttackEffect::Knockback {
            target: victim,
            strength: f64::from(knockback),
            x,
            z,
        });
        out.push(AttackEffect::AttackerSlowdown);
    }
    out.push(AttackEffect::SyncVictimMotion { target: victim });
    if sweep {
        sound(&mut out, sounds::SWEEP);
        out.push(AttackEffect::Sweep {
            target: victim,
            target_box: target.bounding_box,
            base,
            strength,
            source: source.clone(),
            x,
            z,
        });
        out.push(AttackEffect::SweepParticle { dx: -x, dz: -z });
    }
    if critical {
        sound(&mut out, sounds::CRIT);
        out.push(AttackEffect::Animate {
            target: victim,
            action: 1,
        });
    } else if !sweep {
        sound(&mut out, if full { sounds::STRONG } else { sounds::WEAK });
    }
    if magic > 0.0 {
        out.push(AttackEffect::Animate {
            target: victim,
            action: 2,
        });
    }
    out.push(AttackEffect::PostAttack {
        target: victim,
        source,
    });
    if let Some(amount) = weapon_damage(weapon) {
        out.push(AttackEffect::WeaponDamage { amount });
    }
    out.push(AttackEffect::DamageIndicators {
        target: victim,
        pos: mid_height(&target.bounding_box),
    });
    out.push(AttackEffect::Exhaustion(COMBAT_EXHAUSTION));
    out.push(AttackEffect::NoDamage);
    out
}

#[cfg(test)]
mod tests;
