//! The sulfur cube archetypes (M11c1 CU, `SulfurCubeArchetypes.bootstrap`): what the item in a
//! cube's body slot makes it do.
//!
//! The data pack registry `minecraft:sulfur_cube_archetype` holds twelve entries in 26.3 and
//! thirteen in 26.4 (the cold archetype adds a location-based disk effect, applied by
//! `super::cold_disk`), each owning an
//! item tag (`#minecraft:sulfur_cube_archetype/<name>`) and these fields, which Plank keeps
//! as a table because the synced registry only carries the names:
//!
//! * the attribute modifiers: `archetype(speed, bounce, friction, drag)` adds
//!   `knockback_resistance` and `explosion_knockback_resistance` of `-speed`, `bounciness` of
//!   `bounce`, and multiplies `friction_modifier` and `air_drag_modifier` by `friction` and
//!   `drag` (an `add_multiplied_total` of the factor minus 1); a modifier is named
//!   `<archetype>_add_<attribute>` or `<archetype>_mul_<attribute>`;
//! * `buoyant`: the cube floats in fluids while it holds the item;
//! * `explosion`: power, fire and fuse (the explosive archetype: 3, no fire, 120 ticks);
//! * `contact_damage`: a damage type, an amount and whether it is attributed to the cube (the
//!   hot archetype: `sulfur_cube_hot`, 1.0, not attributed);
//! * `knockback_modifiers`: the horizontal and vertical power of a hit;
//! * `sound_settings`: the hit and push sounds, the impulse threshold and cooldown seconds of
//!   the push sound.
//!
//! A cube with no matching archetype keeps [`DEFAULT_KNOCKBACK`] and [`default_sound`].

use crate::attribute::{AttributeModifier, Operation};

/// `DEFAULT_KNOCKBACK_MODIFIERS`: horizontal and vertical power.
pub const DEFAULT_KNOCKBACK: (f32, f32) = (0.33, 0.06);

/// A cube's sound settings (`SulfurCubeArchetype.SoundSettings`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundSettings {
    /// The sound of a hit.
    pub hit: &'static str,
    /// The sound of a push.
    pub push: &'static str,
    /// The squared-speed threshold above which a push sounds.
    pub threshold: f32,
    /// The seconds between two push sounds.
    pub cooldown: f32,
}

/// `DEFAULT_SOUND_SETTINGS`.
pub const fn default_sound() -> SoundSettings {
    SoundSettings {
        hit: "minecraft:entity.sulfur_cube.regular.hit",
        push: "minecraft:entity.sulfur_cube.regular.push",
        threshold: 0.2,
        cooldown: 0.5,
    }
}

/// `SulfurCubeArchetype.ExplosionData`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplosionData {
    /// The explosion power.
    pub power: i32,
    /// Whether it sets fires.
    pub causes_fire: bool,
    /// The fuse in ticks.
    pub fuse: i32,
}

/// `SulfurCubeArchetype.ContactDamage` with a constant amount.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContactDamage {
    /// The damage type.
    pub damage_type: &'static str,
    /// The amount (`ConstantFloat`).
    pub amount: f32,
    /// Whether the cube is the damage's attacker for every victim (else only for players).
    pub attribute_to_source: bool,
}

/// One archetype of the registry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Archetype {
    /// The registry name without the namespace.
    pub name: &'static str,
    /// `(speed, bounce, friction, drag)` of the `archetype(..)` helper.
    pub physics: (f32, f32, f32, f32),
    /// Whether the cube floats in fluids.
    pub buoyant: bool,
    /// The explosion, when it has one.
    pub explosion: Option<ExplosionData>,
    /// The contact damage, when it has one.
    pub contact: Option<ContactDamage>,
    /// The knockback modifiers (horizontal, vertical).
    pub knockback: (f32, f32),
    /// The sound settings.
    pub sound: SoundSettings,
}

const fn sounds(
    hit: &'static str,
    push: &'static str,
    threshold: f32,
    cooldown: f32,
) -> SoundSettings {
    SoundSettings {
        hit,
        push,
        threshold,
        cooldown,
    }
}

/// The archetypes in the registry's order (twelve in 26.3; 26.4 adds `cold`).
pub const ARCHETYPES: [Archetype; 13] = [
    Archetype {
        name: "bouncy",
        physics: (2.0, 0.9, 0.3, 0.01),
        buoyant: true,
        explosion: None,
        contact: None,
        knockback: (0.4125, 0.105),
        sound: sounds(
            "minecraft:entity.sulfur_cube.bouncy.hit",
            "minecraft:entity.sulfur_cube.bouncy.push",
            0.3,
            0.7,
        ),
    },
    Archetype {
        name: "explosive",
        physics: (1.0, 0.5, 0.3, 0.3),
        buoyant: true,
        explosion: Some(ExplosionData {
            power: 3,
            causes_fire: false,
            fuse: 120,
        }),
        contact: None,
        knockback: (0.4125, 0.09),
        sound: sounds(
            "minecraft:entity.sulfur_cube.explosive.hit",
            "minecraft:entity.sulfur_cube.explosive.push",
            0.1,
            0.7,
        ),
    },
    Archetype {
        name: "fast_flat",
        physics: (1.0, 0.5, 0.2, 0.01),
        buoyant: false,
        explosion: None,
        contact: None,
        knockback: (0.9125, 0.09),
        sound: sounds(
            "minecraft:entity.sulfur_cube.fast_flat.hit",
            "minecraft:entity.sulfur_cube.fast_flat.push",
            0.03,
            0.9,
        ),
    },
    Archetype {
        name: "fast_sliding",
        physics: (-0.5, 0.1, 0.05, 0.01),
        buoyant: false,
        explosion: None,
        contact: None,
        knockback: (0.6625, 0.09),
        sound: sounds(
            "minecraft:entity.sulfur_cube.fast_sliding.hit",
            "minecraft:entity.sulfur_cube.fast_sliding.push",
            0.05,
            1.0,
        ),
    },
    Archetype {
        name: "high_resistance",
        physics: (-0.7, 0.2, 1.0, 0.01),
        buoyant: false,
        explosion: None,
        contact: None,
        knockback: (0.4125, 0.09),
        sound: sounds(
            "minecraft:entity.sulfur_cube.high_resistance.hit",
            "minecraft:entity.sulfur_cube.high_resistance.push",
            0.03,
            0.7,
        ),
    },
    Archetype {
        name: "hot",
        physics: (1.0, 0.5, 0.3, 0.1),
        buoyant: true,
        explosion: None,
        contact: Some(ContactDamage {
            damage_type: "minecraft:sulfur_cube_hot",
            amount: 1.0,
            attribute_to_source: false,
        }),
        knockback: (0.4125, 0.09),
        sound: sounds(
            "minecraft:entity.sulfur_cube.hot.hit",
            "minecraft:entity.sulfur_cube.hot.push",
            0.2,
            0.7,
        ),
    },
    Archetype {
        name: "light",
        physics: (1.0, 1.0, 0.3, 1.8),
        buoyant: true,
        explosion: None,
        contact: None,
        knockback: (0.4125, 0.18),
        sound: sounds(
            "minecraft:entity.sulfur_cube.light.hit",
            "minecraft:entity.sulfur_cube.light.push",
            0.2,
            0.7,
        ),
    },
    Archetype {
        name: "regular",
        physics: (1.0, 0.5, 0.3, 0.1),
        buoyant: true,
        explosion: None,
        contact: None,
        knockback: (0.4125, 0.09),
        sound: sounds(
            "minecraft:entity.sulfur_cube.regular.hit",
            "minecraft:entity.sulfur_cube.regular.push",
            0.2,
            0.5,
        ),
    },
    Archetype {
        name: "slow_bouncy",
        physics: (-0.4, 0.6, 0.3, 0.05),
        buoyant: false,
        explosion: None,
        contact: None,
        knockback: (0.4125, 0.24),
        sound: sounds(
            "minecraft:entity.sulfur_cube.slow_bouncy.hit",
            "minecraft:entity.sulfur_cube.slow_bouncy.push",
            0.05,
            0.5,
        ),
    },
    Archetype {
        name: "slow_flat",
        physics: (-0.5, 0.4, 0.4, 0.1),
        buoyant: false,
        explosion: None,
        contact: None,
        knockback: (0.4125, 0.105),
        sound: sounds(
            "minecraft:entity.sulfur_cube.slow_flat.hit",
            "minecraft:entity.sulfur_cube.slow_flat.push",
            0.03,
            0.9,
        ),
    },
    Archetype {
        name: "slow_sliding",
        physics: (-0.8, 0.1, 0.05, 0.01),
        buoyant: false,
        explosion: None,
        contact: None,
        knockback: (0.4125, 0.09),
        sound: sounds(
            "minecraft:entity.sulfur_cube.slow_sliding.hit",
            "minecraft:entity.sulfur_cube.slow_sliding.push",
            0.02,
            1.0,
        ),
    },
    Archetype {
        // 26.4 only (no such tag in 26.3): blue ice, with the cold archetype's location
        // effect (a Frost-Walker-like disk under the cube; see `super::cold_disk`).
        name: "cold",
        physics: (-0.5, 0.1, 0.05, 0.01),
        buoyant: false,
        explosion: None,
        contact: None,
        knockback: (0.6625, 0.09),
        sound: sounds(
            "minecraft:entity.sulfur_cube.fast_sliding.hit",
            "minecraft:entity.sulfur_cube.fast_sliding.push",
            0.05,
            1.0,
        ),
    },
    Archetype {
        name: "sticky",
        physics: (2.0, 0.0, 2.0, 0.01),
        buoyant: false,
        explosion: None,
        contact: None,
        knockback: (0.4125, 0.09),
        sound: sounds(
            "minecraft:entity.sulfur_cube.sticky.hit",
            "minecraft:entity.sulfur_cube.sticky.push",
            0.05,
            0.5,
        ),
    },
];

impl Archetype {
    /// The item tag that selects this archetype.
    pub fn tag(&self) -> String {
        format!("minecraft:sulfur_cube_archetype/{}", self.name)
    }

    /// The attribute modifiers (`AttributeEntry.add` and `.multiply`), the attribute first. The
    /// amounts are the floats of the source widened to doubles.
    pub fn modifiers(&self) -> Vec<(String, AttributeModifier)> {
        let (speed, bounce, friction, drag) = self.physics;
        let add = |attribute: &str, amount: f32| {
            (
                format!("minecraft:{attribute}"),
                AttributeModifier::new(
                    format!("minecraft:{}_add_{attribute}", self.name),
                    f64::from(amount),
                    Operation::AddValue,
                ),
            )
        };
        let multiply = |attribute: &str, factor: f32| {
            (
                format!("minecraft:{attribute}"),
                AttributeModifier::new(
                    format!("minecraft:{}_mul_{attribute}", self.name),
                    f64::from(factor) - 1.0,
                    Operation::AddMultipliedTotal,
                ),
            )
        };
        vec![
            add("knockback_resistance", -speed),
            add("explosion_knockback_resistance", -speed),
            add("bounciness", bounce),
            multiply("friction_modifier", friction),
            multiply("air_drag_modifier", drag),
        ]
    }
}

/// `matchingArchetypes(stack)`: every archetype whose item tag holds `item`, in the registry's
/// order.
pub fn matching(item: plank_items::ItemId) -> Vec<&'static Archetype> {
    if item.is_air() {
        return Vec::new();
    }
    ARCHETYPES
        .iter()
        .filter(|archetype| {
            plank_data::tags::registry_tag("minecraft:item", &archetype.tag())
                .is_some_and(|tag| tag.contains(u32::from(item.raw())))
        })
        .collect()
}
