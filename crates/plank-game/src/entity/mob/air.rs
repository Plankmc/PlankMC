//! The air supply: what each living type does differently from `LivingEntity` and `Entity`.
//! The rule covers `canBreatheUnderwater`, `decreaseAirSupply`, `increaseAirSupply`,
//! `getMaxAirSupply` and the `handleAirSupply` of the types that suffer out of water; both
//! supported releases have the same ones. The mob's base tick ([`super::tick`]) applies the
//! first four, [`super::kinds::after_base_tick`] the last. The player's own tick is
//! `living::tick`.

use super::Mob;
use super::kinds::sulfur_cube;
use super::species::Species;

/// Who besides the `can_breathe_under_water` tag and the water breathing effects may stay
/// under water (`canBreatheUnderwater`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Breath {
    /// Nobody else.
    Tag,
    /// The baby (`HappyGhast`).
    Baby,
    /// One with a block in its body slot (`SulfurCube`).
    BodyItem,
}

/// What a tick under water takes from a mob that cannot breathe there
/// (`decreaseAirSupply`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loss {
    /// One point, unless `oxygen_bonus` spares it.
    Usual,
    /// Nothing: the type never drowns (`IronGolem`).
    Never,
}

/// How the air comes back (`increaseAirSupply`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refill {
    /// Four points a tick.
    Steady,
    /// The whole supply at once (`Dolphin`).
    Full,
}

/// What the air does out of water (`handleAirSupply`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Land {
    /// Nothing of its own.
    Nothing,
    /// It runs out and the mob drowns (`WaterAnimal`, `AgeableWaterCreature`).
    Suffocates,
    /// It runs out and the mob dries out; not without AI (`Nautilus`).
    DriesOut,
    /// As [`Land::DriesOut`], but rain keeps it wet too (`Axolotl`).
    DriesOutUnlessRain,
}

/// The air rule of a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    /// Who may stay under water.
    pub breath: Breath,
    /// What a tick under water takes.
    pub loss: Loss,
    /// `getMaxAirSupply`.
    pub max: i32,
    /// How the air comes back.
    pub refill: Refill,
    /// What happens out of water.
    pub land: Land,
}

/// `LivingEntity`'s own rule, with `Entity`'s maximum.
const USUAL: Rule = Rule {
    breath: Breath::Tag,
    loss: Loss::Usual,
    max: super::tick::MAX_AIR,
    refill: Refill::Steady,
    land: Land::Nothing,
};

/// The rule of the entity type `type_id`.
pub fn rule(type_id: i32) -> Rule {
    let name = crate::entity::types::type_name(type_id).unwrap_or_default();
    match name.strip_prefix("minecraft:").unwrap_or(name) {
        "happy_ghast" => Rule {
            breath: Breath::Baby,
            ..USUAL
        },
        "sulfur_cube" => Rule {
            breath: Breath::BodyItem,
            ..USUAL
        },
        "iron_golem" => Rule {
            loss: Loss::Never,
            ..USUAL
        },
        "dolphin" => Rule {
            max: super::kinds::dolphin::MAX_AIR,
            refill: Refill::Full,
            ..USUAL
        },
        "axolotl" => Rule {
            max: super::kinds::axolotl::MAX_AIR,
            land: Land::DriesOutUnlessRain,
            ..USUAL
        },
        "nautilus" => Rule {
            land: Land::DriesOut,
            ..USUAL
        },
        "cod" | "salmon" | "pufferfish" | "tropical_fish" | "tadpole" | "squid" | "glow_squid" => {
            Rule {
                land: Land::Suffocates,
                ..USUAL
            }
        }
        _ => USUAL,
    }
}

/// Whether the type's own rule lets this `mob` breathe under water.
pub fn breathes_by_itself(breath: Breath, mob: &Mob) -> bool {
    match breath {
        Breath::Tag => false,
        Breath::Baby => mob.is_baby(),
        Breath::BodyItem => {
            matches!(mob.species, Species::SulfurCube(_)) && sulfur_cube::has_body(mob)
        }
    }
}

#[cfg(test)]
mod tests;
