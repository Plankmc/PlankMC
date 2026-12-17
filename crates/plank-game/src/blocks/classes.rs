//! Shared answers about official block classes.
//!
//! The data probe gives every block its official class name, not its hierarchy, so a rule of
//! the form `block instanceof X` is a list of X's subclasses. Keeping each list in one place
//! (instead of a `matches!` at every call site) lets a test walk the whole block table and
//! report a class the list forgot.

/// Whether `class` is an `IceBlock` (26.4: `IceBlock`, and its subclasses `FrostedIceBlock`,
/// `CrackingIceBlock` and `BrittleIceBlock`).
pub fn is_ice_block(class: &str) -> bool {
    matches!(
        class,
        "IceBlock" | "FrostedIceBlock" | "CrackingIceBlock" | "BrittleIceBlock"
    )
}

/// What an `IceBlock` leaves when it melts: `IceBlock.meltsInto` is water, but
/// `BrittleIceBlock` overrides it with air (the method became an instance method in 26.4 for
/// that override).
pub fn melts_into(class: &str) -> &'static str {
    if class == "BrittleIceBlock" {
        "minecraft:air"
    } else {
        "minecraft:water"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every block class whose name ends in `IceBlock` is in the ice list (a new subclass is
    /// caught here), and the list has no name the 26.4 block table lacks.
    #[test]
    fn the_ice_list_covers_the_block_table() {
        let mut seen = Vec::new();
        for index in 0..plank_data::blocks::BLOCKS.len() {
            let Some(physics) = plank_data::physics::block(index) else {
                continue;
            };
            if physics.class.ends_with("IceBlock") {
                seen.push(physics.class);
                assert!(is_ice_block(physics.class), "{}", physics.class);
            }
        }
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(
            seen,
            ["BrittleIceBlock", "FrostedIceBlock", "IceBlock"],
            "CrackingIceBlock is abstract and has no registered block"
        );
    }
}
