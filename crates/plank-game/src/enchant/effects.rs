//! Enchantment effect components used in M10 (M10 design D34): `damage`,
//! `damage_protection`, `damage_immunity`, `knockback`, `armor_effectiveness`, `attributes`,
//! `post_attack` (`ignite`, `damage_entity`, `change_item_damage`; `explode` and
//! `apply_impulse` defined for M10b), `item_damage`, `repair_with_xp`, `location_changed`,
//! `tick`, `equipment_drops`, `prevent_equipment_drop`, `prevent_armor_change`.
//!
//! W0 stub: the post-attack results the melee resolver applies. EN (W1) fills the rest.

/// Who a post-attack effect applies to (`EnchantmentTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostAttackTarget {
    /// The attacker.
    Attacker,
    /// The damaging entity (the projectile in M10b, the attacker in melee).
    DamagingEntity,
    /// The victim.
    Victim,
}

/// One result of `doPostAttackEffects`, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum PostAttackEffect {
    /// `ignite` (Fire Aspect): set `target` on fire for `seconds`.
    Ignite {
        /// Who burns.
        target: PostAttackTarget,
        /// Seconds.
        seconds: f32,
    },
    /// `damage_entity` (Thorns): hurt `target` with `kind` for `amount`.
    DamageEntity {
        /// Who is hurt.
        target: PostAttackTarget,
        /// The `minecraft:damage_type` key.
        kind: String,
        /// The amount.
        amount: f32,
    },
    /// `change_item_damage` (Thorns): the enchanted item takes `amount` damage.
    ChangeItemDamage {
        /// The damage.
        amount: i32,
    },
}
