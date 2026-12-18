//! The entity types' `PASSENGER` and `VEHICLE` attachment points (`EntityType.Builder`'s
//! `passengerAttachments`, `vehicleAttachment` and `ridingOffset`), the data behind where a
//! rider sits on its vehicle. A type with no entry takes vanilla's fallback: the passenger
//! point at the top of the box and the vehicle point at the origin.

use plank_types::Vec3;

/// A single-point passenger attachment `(0, y, 0)`.
const fn up(y: f32) -> [[f32; 3]; 1] {
    [[0.0, y, 0.0]]
}

const MINECART: [[f32; 3]; 1] = up(0.1875);

/// `passengerAttachments` by entity type name: the points in passenger order.
const PASSENGER: &[(&str, &[[f32; 3]])] = &[
    ("minecraft:cat", &up(0.5125)),
    ("minecraft:chest_minecart", &MINECART),
    ("minecraft:chicken", &[[0.0, 0.7, -0.1]]),
    ("minecraft:command_block_minecart", &MINECART),
    ("minecraft:cow", &up(1.36875)),
    ("minecraft:donkey", &up(1.1125)),
    ("minecraft:drowned", &up(2.0125)),
    ("minecraft:elder_guardian", &up(2.350_625)),
    ("minecraft:ender_dragon", &up(3.0)),
    ("minecraft:enderman", &up(2.80625)),
    ("minecraft:endermite", &up(0.2375)),
    ("minecraft:evoker", &up(2.0)),
    ("minecraft:fox", &[[0.0, 0.6375, -0.25]]),
    ("minecraft:frog", &[[0.0, 0.375, -0.25]]),
    ("minecraft:frostbite", &up(2.0125)),
    ("minecraft:furnace_minecart", &MINECART),
    ("minecraft:ghast", &up(4.0625)),
    ("minecraft:goat", &up(1.1125)),
    ("minecraft:guardian", &up(0.975)),
    (
        "minecraft:happy_ghast",
        &[
            [0.0, 4.0, 1.7],
            [-1.7, 4.0, 0.0],
            [0.0, 4.0, -1.7],
            [1.7, 4.0, 0.0],
        ],
    ),
    ("minecraft:hoglin", &up(1.49375)),
    ("minecraft:hopper_minecart", &MINECART),
    ("minecraft:horse", &up(1.44375)),
    ("minecraft:husk", &up(2.075)),
    ("minecraft:illusioner", &up(2.0)),
    ("minecraft:llama", &[[0.0, 1.37, -0.3]]),
    ("minecraft:minecart", &MINECART),
    ("minecraft:mooshroom", &up(1.36875)),
    ("minecraft:mule", &up(1.2125)),
    ("minecraft:nautilus", &up(1.1375)),
    ("minecraft:ocelot", &up(0.6375)),
    ("minecraft:parrot", &up(0.4625)),
    ("minecraft:phantom", &up(0.3375)),
    ("minecraft:pig", &up(0.86875)),
    ("minecraft:piglin", &up(2.0125)),
    ("minecraft:piglin_brute", &up(2.0125)),
    ("minecraft:pillager", &up(2.0)),
    ("minecraft:ravager", &[[0.0, 2.2625, -0.0625]]),
    ("minecraft:sheep", &up(1.2375)),
    ("minecraft:silverfish", &up(0.2375)),
    ("minecraft:skeleton_horse", &up(1.31875)),
    ("minecraft:sniffer", &up(2.09375)),
    ("minecraft:spawner_minecart", &MINECART),
    ("minecraft:spider", &up(0.765)),
    ("minecraft:tnt_minecart", &MINECART),
    ("minecraft:trader_llama", &[[0.0, 1.37, -0.3]]),
    ("minecraft:turtle", &[[0.0, 0.55625, -0.25]]),
    ("minecraft:vex", &up(0.7375)),
    ("minecraft:vindicator", &up(2.0)),
    ("minecraft:warden", &up(3.15)),
    ("minecraft:witch", &up(2.2625)),
    ("minecraft:wolf", &[[0.0, 0.81875, -0.0625]]),
    ("minecraft:zoglin", &up(1.49375)),
    ("minecraft:zombie", &up(2.0125)),
    ("minecraft:zombie_horse", &up(1.31875)),
    ("minecraft:zombie_nautilus", &up(1.1375)),
    ("minecraft:zombie_villager", &up(2.125)),
    ("minecraft:zombified_piglin", &up(2.0)),
];

/// The `VEHICLE` attachment height by entity type name (`ridingOffset` is its negation; a
/// player's and a mannequin's is `Avatar.DEFAULT_VEHICLE_ATTACHMENT`).
const VEHICLE: &[(&str, f32)] = &[
    ("minecraft:allay", -0.04),
    ("minecraft:bogged", 0.7),
    ("minecraft:drowned", 0.7),
    ("minecraft:evoker", 0.6),
    ("minecraft:frostbite", 0.7),
    ("minecraft:ghast", -0.5),
    ("minecraft:giant", 3.75),
    ("minecraft:happy_ghast", -0.5),
    ("minecraft:husk", 0.7),
    ("minecraft:illusioner", 0.6),
    ("minecraft:parched", 0.7),
    ("minecraft:phantom", 0.125),
    ("minecraft:piglin", 0.7),
    ("minecraft:piglin_brute", 0.7),
    ("minecraft:pillager", 0.6),
    ("minecraft:skeleton", 0.7),
    ("minecraft:stray", 0.7),
    ("minecraft:vex", -0.04),
    ("minecraft:vindicator", 0.6),
    ("minecraft:wither_skeleton", 0.875),
    ("minecraft:zombie", 0.7),
    ("minecraft:zombie_villager", 0.7),
    ("minecraft:zombified_piglin", 0.7),
];

fn point([x, y, z]: [f32; 3], scale: f64) -> Vec3 {
    Vec3::new(
        f64::from(x) * scale,
        f64::from(y) * scale,
        f64::from(z) * scale,
    )
}

/// The passenger attachment point `index` of the type `name` (clamped to its last point),
/// scaled by the vehicle's `getScale` (`getDimensions` scales the attachments), or
/// `None` for a type without an entry.
pub fn passenger_point(name: &str, index: usize, scale: f64) -> Option<Vec3> {
    let (_, points) = PASSENGER.iter().find(|(n, _)| *n == name)?;
    let last = points.len().checked_sub(1)?;
    points
        .get(index.min(last))
        .copied()
        .map(|p| point(p, scale))
}

/// The average of the type `name`'s `PASSENGER` points (`EntityAttachments.getAverage`,
/// unrotated), scaled by `scale`, or `(0, height, 0)` for a type without an entry (the
/// fallback point, whose `height` the caller already scaled).
#[allow(
    clippy::cast_precision_loss,
    reason = "a type has at most a few points"
)]
pub fn passenger_average(name: &str, height: f64, scale: f64) -> Vec3 {
    let Some((_, points)) = PASSENGER.iter().find(|(n, _)| *n == name) else {
        return Vec3::new(0.0, height, 0.0);
    };
    let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
    for point in *points {
        x += f64::from(point[0]);
        y += f64::from(point[1]);
        z += f64::from(point[2]);
    }
    let count = points.len() as f64;
    Vec3::new(x / count * scale, y / count * scale, z / count * scale)
}

/// `Avatar.DEFAULT_VEHICLE_ATTACHMENT`'s height: a double, unlike the `ridingOffset` floats.
pub const AVATAR_VEHICLE_HEIGHT: f64 = 0.6;

/// The vehicle attachment height of the type `name`, scaled by the rider's `getScale`, or
/// `None` for a type without an entry.
pub fn vehicle_height(name: &str, scale: f64) -> Option<f64> {
    if matches!(name, "minecraft:player" | "minecraft:mannequin") {
        return Some(AVATAR_VEHICLE_HEIGHT * scale);
    }
    VEHICLE
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, y)| f64::from(*y) * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_follow_the_vanilla_builders() {
        assert_eq!(
            passenger_point("minecraft:pig", 0, 1.0),
            Some(Vec3::new(0.0, f64::from(0.86875_f32), 0.0))
        );
        // A single-point type clamps its index; the ghast's four points do not.
        assert_eq!(
            passenger_point("minecraft:llama", 3, 1.0),
            passenger_point("minecraft:llama", 0, 1.0)
        );
        assert_eq!(
            passenger_point("minecraft:happy_ghast", 1, 1.0),
            Some(Vec3::new(f64::from(-1.7_f32), 4.0, 0.0))
        );
        assert_eq!(passenger_point("minecraft:cod", 0, 1.0), None);
        assert_eq!(vehicle_height("minecraft:player", 1.0), Some(0.6));
        assert_eq!(
            vehicle_height("minecraft:ghast", 1.0),
            Some(f64::from(-0.5_f32))
        );
        assert_eq!(vehicle_height("minecraft:pig", 1.0), None);
        // `getDimensions` scales the attachments by `getScale`.
        assert_eq!(
            passenger_point("minecraft:pig", 0, 2.0),
            Some(Vec3::new(0.0, f64::from(0.86875_f32) * 2.0, 0.0))
        );
        assert_eq!(
            passenger_average("minecraft:pig", 1.8, 2.0),
            Vec3::new(0.0, f64::from(0.86875_f32) * 2.0, 0.0)
        );
        assert_eq!(
            passenger_average("minecraft:cod", 0.9, 2.0),
            Vec3::new(0.0, 0.9, 0.0),
            "the fallback point is the caller's already-scaled box top"
        );
        assert_eq!(
            vehicle_height("minecraft:zombie", 2.0),
            Some(f64::from(0.7_f32) * 2.0)
        );
    }

    /// Both are `Zombie`s with `ridingOffset(-0.7F)`, so a frostbite sits as high as a husk
    /// on the same vehicle. The table holds the negated offset.
    #[test]
    fn a_frostbite_sits_as_high_as_a_husk() {
        assert_eq!(
            vehicle_height("minecraft:frostbite", 1.0),
            vehicle_height("minecraft:husk", 1.0)
        );
        assert_eq!(
            vehicle_height("minecraft:frostbite", 1.0),
            Some(f64::from(0.7_f32))
        );
    }
}
