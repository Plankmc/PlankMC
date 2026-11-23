//! The melee resolver (M10 design D37, CB §1.4–§1.6): a pure function from an attacker and a
//! target snapshot to the ordered effects of `Player.attack` (damage, source, the strength
//! scale, the sprint knockback sound, critical hits, the sweep, the hurt, the extra knockback,
//! sounds, `animate`, post-attack effects, durability, `damage_dealt`, damage indicator
//! particles, exhaustion), which the application applies (`game/combat/apply.rs`).
//!
//! W0 stub: no effect. MR (W4) fills it.

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_types::Vec3;

use crate::entity::EntityRef;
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
    /// Hurt `target` with `source` for `amount` (through the pipeline, D23).
    Hurt {
        /// The victim.
        target: EntityRef,
        /// The source.
        source: DamageSource,
        /// The amount.
        amount: f32,
    },
    /// A sound at the attacker (`player.attack.*`), Paper's fan-out.
    Sound {
        /// `minecraft:sound_event` registry id.
        sound: u32,
    },
    /// `animate` of the target (1 critical, 2 magic).
    Animate {
        /// The target.
        target: EntityRef,
        /// The action.
        action: u8,
    },
    /// Knockback of `target` along `(x, z)` with `strength`.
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
    /// The attacker's exhaustion.
    Exhaustion(f32),
    /// The attack did nothing (`attack.nodamage`).
    NoDamage,
}

/// `Player.attack(target)` as ordered effects.
pub fn attack(
    attacker: &AttackerSnapshot,
    target: &TargetSnapshot,
    random: &mut JavaRandom,
) -> Vec<AttackEffect> {
    let _ = (attacker, target, random);
    Vec::new()
}
