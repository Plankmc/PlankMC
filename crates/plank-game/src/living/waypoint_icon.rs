//! A living entity's locator-bar icon (`world.waypoints.Waypoint.Icon`): the
//! style asset and the optional color override `/waypoint modify` sets. Saved
//! as the `locator_bar_icon` compound only when it differs from the default
//! (`hasData`), exactly like vanilla's `LivingEntity` save.

use plank_nbt::{Compound, Tag};
use plank_types::Identifier;

/// The default style asset (`WaypointStyleAssets.DEFAULT`).
pub const DEFAULT_STYLE: &str = "minecraft:default";

/// One waypoint icon (`Waypoint.Icon`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaypointIcon {
    /// The style asset id.
    pub style: Identifier,
    /// The color override as a full ARGB int's bits (`0x00RRGGBB` for a team
    /// color's `rgb()`, `0xFFRRGGBB` for a hex color): only the low three
    /// bytes reach the wire and readers mask them the same way.
    pub color: Option<u32>,
}

impl Default for WaypointIcon {
    fn default() -> Self {
        Self {
            style: Identifier::minecraft("default")
                .unwrap_or_else(|e| panic!("static identifier {DEFAULT_STYLE}: {e}")),
            color: None,
        }
    }
}

impl WaypointIcon {
    /// `hasData`: a non-default style or a color override.
    pub fn has_data(&self) -> bool {
        self.style.as_str() != DEFAULT_STYLE || self.color.is_some()
    }

    /// The color this icon transmits with a team color of `team_rgb` as the
    /// override (`cloneAndAssignStyle`): the icon's own color wins, the
    /// team's `rgb()` (already mapped for black by the caller) fills in.
    pub fn transmitted_color(&self, team_rgb: Option<u32>) -> Option<u32> {
        self.color.or(team_rgb)
    }

    /// Reads the icon from its `locator_bar_icon` compound (`Waypoint.Icon.CODEC`):
    /// `style` is required, `color` optional; anything that does not decode
    /// is the default icon, like vanilla's lenient read.
    pub fn from_compound(compound: Option<&Compound>) -> Self {
        let Some(compound) = compound else {
            return Self::default();
        };
        let Some(style) = compound
            .string("style")
            .and_then(|style| Identifier::parse(style).ok())
        else {
            return Self::default();
        };
        #[allow(clippy::cast_sign_loss)] // the stored int's bits are the color
        let color = compound
            .get("color")
            .and_then(Tag::to_int)
            .map(|c| c as u32);
        Self { style, color }
    }

    /// The `locator_bar_icon` compound (`Waypoint.Icon.CODEC`).
    pub fn to_compound(&self) -> Compound {
        let mut compound = Compound::new();
        compound.insert("style", self.style.to_string());
        if let Some(color) = self.color {
            #[allow(clippy::cast_possible_wrap)]
            compound.insert("color", color as i32);
        }
        compound
    }

    /// Writes the compound into `out` under `locator_bar_icon` when the icon
    /// has data.
    pub fn write_into(&self, out: &mut Compound) {
        if self.has_data() {
            out.insert("locator_bar_icon", Tag::Compound(self.to_compound()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_have_no_data() {
        let icon = WaypointIcon::default();
        assert!(!icon.has_data());
        assert_eq!(icon.style.as_str(), DEFAULT_STYLE);
        assert_eq!(WaypointIcon::from_compound(None), icon);
        let mut out = Compound::new();
        icon.write_into(&mut out);
        assert!(!out.contains_key("locator_bar_icon"));
    }

    #[test]
    fn round_trips_style_and_color() {
        let icon = WaypointIcon {
            style: Identifier::parse("test:bowtie").unwrap(),
            color: Some(0xFF12_3456),
        };
        assert!(icon.has_data());
        let compound = icon.to_compound();
        assert_eq!(compound.string("style"), Some("test:bowtie"));
        assert_eq!(
            compound.get("color").and_then(Tag::to_int),
            Some(0xFF12_3456u32.cast_signed())
        );
        assert_eq!(WaypointIcon::from_compound(Some(&compound)), icon);

        let color_only = WaypointIcon {
            color: Some(0x00FF_5555),
            ..WaypointIcon::default()
        };
        let back = WaypointIcon::from_compound(Some(&color_only.to_compound()));
        assert_eq!(back, color_only);
    }

    #[test]
    fn an_undecodable_compound_is_the_default() {
        let mut compound = Compound::new();
        compound.insert("style", "Not An Id");
        assert_eq!(
            WaypointIcon::from_compound(Some(&compound)),
            WaypointIcon::default()
        );
        assert_eq!(
            WaypointIcon::from_compound(Some(&Compound::new())),
            WaypointIcon::default()
        );
    }

    #[test]
    fn the_team_color_only_fills_an_empty_override() {
        let mut icon = WaypointIcon::default();
        assert_eq!(icon.transmitted_color(Some(0xFF_5555)), Some(0xFF_5555));
        icon.color = Some(0x12_3456);
        assert_eq!(icon.transmitted_color(Some(0xFF_5555)), Some(0x12_3456));
        assert_eq!(icon.transmitted_color(None), Some(0x12_3456));
    }
}
