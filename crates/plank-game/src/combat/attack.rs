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
//! Not here: the deflect of redirectable projectiles (the application's, M10b B48);
//! statistics (`damage_dealt`, D4); teams (allies are never skipped). A stored target (a mob,
//! an armor stand, a boat) is resolved like a player, without the living entity's parts when
//! it is not living; the application hurts it by its kind.
//!
//! M10b (design B43–B47): the mace's item bonus and source (`mace_smash`), its `hurtEnemy`
//! ([`AttackEffect::Smash`], resolved by [`super::mace::hurt_enemy`] at apply time) and
//! `postHurtEnemy` ([`AttackEffect::ResetFallDistance`]); the spear's stab hits
//! ([`AttackEffect::StabHit`]) and their sounds, swing and impulse; the state a player keeps
//! for its weapons between ticks ([`WeaponMemory`]).

use plank_data::shapes::Aabb;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::{BlockPos, Vec3};

use crate::enchant;
use crate::entity::EntityRef;
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use crate::util::mth::{cos, sin};

/// What a player keeps for its weapons between ticks (M10b; not saved, as vanilla).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeaponMemory {
    /// The kinetic charge's contact memory (`recentKineticEnemies`, B46).
    pub kinetic: super::spear::KineticMemory,
    /// The ticks a kinetic weapon has been used, when this tick's use tick passed its delay:
    /// the application runs the charge after the living tick (B46,
    /// [`super::spear::kinetic_tick`]).
    pub kinetic_due: Option<i32>,
}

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
    /// The weapon (`getWeaponItem`): the main-hand stack, or a Riptide spin's trident.
    pub weapon: ItemStack,
    /// The main-hand stack when it is not the weapon (a spin with an off-hand trident): the
    /// sweep still asks the main hand for a sword.
    pub main_hand: Option<ItemStack>,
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
    /// Gliding with an elytra (the mace's smash needs it false, B43).
    pub fall_flying: bool,
}

/// What the resolver reads about the target.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetSnapshot {
    /// The target.
    pub target: EntityRef,
    /// Its box.
    pub bounding_box: Aabb,
    /// A living target (players; M11a: stored mobs).
    pub living: bool,
    /// A child hitbox of a multipart mob: `living` says so of its parent (the item's
    /// `hurtEnemy` and wear), but the box itself takes no critical hit.
    pub part: bool,
    /// Attackable (static entities are, and nothing happens: D38).
    pub attackable: bool,
    /// What the enchantment requirements read of the target (M11a: a mob's type and
    /// equipment, for Smite and Bane of Arthropods); `None` reads only its reference.
    pub facts: Option<crate::enchant::condition::EntityFacts>,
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
    /// The sweep's victims (`doSweepAttack`, after its sound): every victim found by
    /// [`super::sweep::victims`] around `target_box` (players, mobs and normal armor stands;
    /// never an ally) is hurt with `source` for the enchanted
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
    /// `MaceItem.hurtEnemy` of a smash (B43): the application resolves it with
    /// [`super::mace::hurt_enemy`] (it needs the victim's ground state and the level) and
    /// applies the effects it gives in place.
    Smash(Smash),
    /// The smash on the attacker (B43): its vertical motion becomes `0.01f`, sent to itself at
    /// once (`set_entity_motion`), and its impulse context takes the lower of the current
    /// impact and its position, grace 40.
    SmashAttacker,
    /// A sound at the attacker in the players category, to every player in range
    /// (`level.playSound(null, …)`; the smash sounds, the spear's hit and Lunge sounds), or to
    /// all but the attacker when `except_attacker` (`playSound(attacker, …)`: the spear's
    /// attack sound).
    LevelSound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
        /// The attacker does not hear it.
        except_attacker: bool,
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
    },
    /// `level_event` at `pos` to the players in range (the smash's 2013, data 750).
    LevelEvent {
        /// Event id.
        event: i32,
        /// Where.
        pos: BlockPos,
        /// Data.
        data: i32,
    },
    /// The smash's area knockback of `target` (B43): with `p = power × (1 −
    /// knockback_resistance)`, when positive the target is pushed by `(dx × p, 0.7f, dz × p)`
    /// and a player gets its motion at once.
    AreaPush {
        /// The pushed entity.
        target: EntityRef,
        /// The unit direction's x (from the victim to the target).
        dx: f64,
        /// The unit direction's z.
        dz: f64,
        /// `(3.5 − distance) × 0.7f × (fall > 5 ? 2 : 1)`.
        power: f64,
    },
    /// `MaceItem.postHurtEnemy` of a smash: the attacker's fall distance resets (its landing
    /// deals no damage, X2 S11).
    ResetFallDistance,
    /// One target of a spear's jab or kinetic charge (`Player.stabAttack`, B45, B46).
    StabHit(Box<StabHit>),
    /// The `piercing_weapon`'s hit sound at the attacker to everyone, played only when a
    /// preceding [`AttackEffect::StabHit`] affected its target (B45).
    StabHitSound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
    },
    /// The kinetic charge's entity event 2 on the attacker to everyone (itself included),
    /// sent only when a preceding [`AttackEffect::StabHit`] affected its target (B46).
    KineticHitEvent,
    /// An impulse on the attacker (`apply_impulse`, Lunge B47): added to its motion, sent to
    /// itself at once; the impulse grace becomes at least 10.
    Impulse(Vec3),
    /// The jab's swing (`swingAndResetAttackStrength(MAIN_HAND, attack_animation)`): the
    /// main hand's attack animation to the trackers only; a swing that starts resets both
    /// strength tickers.
    StabSwing,
}

/// The mace's `hurtEnemy` after a smash that hurt its target (B43).
#[derive(Debug, Clone, PartialEq)]
pub struct Smash {
    /// The attacker's entity id.
    pub attacker: i32,
    /// The attacker's position (the sounds; the impulse context).
    pub attacker_pos: Vec3,
    /// The attacker's fall distance.
    pub fall_distance: f64,
    /// The victim.
    pub target: EntityRef,
    /// The victim's box.
    pub target_box: Aabb,
}

/// One stab of `Player.stabAttack` (B45, B46): the application hurts the target when the stab
/// deals damage, then (when it deals knockback) knocks it back 0.4 and then by the extra
/// knockback along `(x, z)`, each followed by the attacker's slowdown and the victim's direct
/// motion when the hurt marked it (a knockback alone reaches only its trackers, X2 S12). When
/// it hurt or knocked back: `animate` 2 for a magic boost, the post-attack effects (when hurt),
/// the weapon's durability, the damage indicators, exhaustion 0.1. A redirectable projectile
/// is deflected instead when the stab deals knockback (`deflectProjectile`).
#[derive(Debug, Clone, PartialEq)]
pub struct StabHit {
    /// The target.
    pub target: EntityRef,
    /// Its box (the indicators' position).
    pub target_box: Aabb,
    /// The weapon's source (spears: `minecraft:spear`).
    pub source: DamageSource,
    /// The damage, when the stab deals damage.
    pub damage: Option<f32>,
    /// The extra knockback strength (`getKnockback`) after the 0.4, when the stab deals
    /// knockback.
    pub knockback: Option<f64>,
    /// Whether a passenger target is taken off its vehicle (`dismounts`).
    pub dismount: bool,
    /// The knockback direction (`sin(yaw)`, `−cos(yaw)`).
    pub direction: (f64, f64),
    /// A positive magic boost (`animate` 2).
    pub magic: bool,
    /// The weapon's slot (durability).
    pub slot: EquipmentSlot,
    /// The durability a living target costs (`weapon.item_damage_per_attack`).
    pub weapon_damage: Option<i32>,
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

/// The melee source of `attacker` (`ItemStack.getDamageSource`): the weapon's `damage_type`
/// component, else the item's own source (a smashing mace: `minecraft:mace_smash`, B43), else
/// `player_attack`, with the attacker as direct and causing entity.
pub fn damage_source(attacker: &AttackerSnapshot) -> DamageSource {
    let smash = super::mace::is_mace(&attacker.weapon)
        && super::mace::can_smash(attacker.fall_distance, attacker.fall_flying);
    item_damage_source(&attacker.weapon, attacker.id, smash)
}

/// `weapon.getDamageSource(player)` for the player `attacker` (`smash`: a mace that smashes).
pub fn item_damage_source(weapon: &ItemStack, attacker: i32, smash: bool) -> DamageSource {
    let kind = match weapon.get(ComponentType::DAMAGE_TYPE) {
        Some(ComponentValue::Ref(id)) => {
            plank_items::registry::entry_of("minecraft:damage_type", *id)
                .unwrap_or("minecraft:player_attack")
        }
        _ if smash => super::mace::SMASH_DAMAGE_TYPE,
        _ => "minecraft:player_attack",
    };
    let me = EntityRef::Player(attacker);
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
        && !target.part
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
        && in_item_tag(
            attacker.main_hand.as_ref().unwrap_or(&attacker.weapon),
            "minecraft:swords",
        )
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
    (f64::from(sin(radians)), -f64::from(cos(radians)))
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
pub fn mid_height(bounding_box: &Aabb) -> Vec3 {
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
pub(crate) fn extra_knockback(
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
    clippy::too_many_lines,
    reason = "vanilla reads the attributes as floats; one function in vanilla's order"
)]
pub fn attack(
    attacker: &AttackerSnapshot,
    target: &TargetSnapshot,
    random: &mut JavaRandom,
) -> Vec<AttackEffect> {
    let mut out = Vec::new();
    // A target that is not living (a boat, a minecart, an end crystal) is hurt too: only
    // what `Player.attack` asks a living entity for is left out (the critical hit, the
    // item's `hurtEnemy` and `postHurtEnemy`).
    if !target.attackable {
        return out;
    }
    let victim = target.target;
    let weapon = &attacker.weapon;
    let source = damage_source(attacker);
    let mut base = attacker.attack_damage as f32;
    let strength = attacker.strength;
    let enchanted = match &target.facts {
        Some(facts) => {
            enchant::modify_damage_filtered("damage", weapon, Some(facts), &source, base, random)
        }
        None => enchant::modify_damage(weapon, Some(victim), &source, base, random),
    };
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
    // `Item.getAttackDamageBonus` (B43): only a smashing mace adds to the scaled base.
    let smash = super::mace::is_mace(weapon)
        && super::mace::can_smash(attacker.fall_distance, attacker.fall_flying);
    if smash {
        base += super::mace::attack_bonus(weapon, attacker.fall_distance);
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
    // `itemAttackInteraction`: `hurtEnemy` (the mace's smash), the post-attack effects, then
    // `postHurtEnemy` (the smash's fall reset, the durability) for an item with `weapon`.
    if smash && target.living {
        out.push(AttackEffect::Smash(Smash {
            attacker: attacker.id,
            attacker_pos: attacker.pos,
            fall_distance: attacker.fall_distance,
            target: victim,
            target_box: target.bounding_box,
        }));
    }
    out.push(AttackEffect::PostAttack {
        target: victim,
        source,
    });
    if target.living
        && let Some(amount) = weapon_damage(weapon)
    {
        if smash {
            out.push(AttackEffect::ResetFallDistance);
        }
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
