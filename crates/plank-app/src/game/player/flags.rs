//! The flags of `Entity.load` on a player (`Invulnerable`, `CustomName`, `Silent`, `NoGravity`,
//! `Glowing` and Paper's additions) and the other values of a player's file that act on the
//! player without being part of its living state. Nothing changes them while the player is
//! online (a command may not change a player's data), so the loaded document keeps them.

use plank_nbt::{Compound, Tag};
use plank_types::{Identifier, TextComponent};

/// The loaded values.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "independent entity flags")]
pub(in crate::game) struct EntityFlags {
    /// `Invulnerable` (`permanentlyInvulnerable`).
    pub invulnerable: bool,
    /// `CustomName`.
    pub custom_name: Option<TextComponent>,
    /// `CustomNameVisible`.
    pub custom_name_visible: bool,
    /// `Silent`.
    pub silent: bool,
    /// `NoGravity`.
    pub no_gravity: bool,
    /// `Glowing` (`hasGlowingTag`).
    pub glowing: bool,
    /// Paper's `Bukkit.invisible` (`persistentInvisibility`).
    pub invisible: bool,
    /// Paper's visual fire: `Paper.FireOverride`, else `HasVisualFire`; `None` follows the
    /// fire ticks.
    pub visual_fire: Option<bool>,
    /// The load put the player in the team its file names, so the `Team` key has done its
    /// work (the scoreboard holds the membership).
    pub team_joined: bool,
    /// `post_effects`: the client's post-processing effects.
    pub post_effects: Vec<Identifier>,
}

impl EntityFlags {
    /// Reads a player's document.
    pub fn load(raw: &Compound) -> Self {
        let flag = |key: &str| raw.boolean(key).unwrap_or(false);
        let visual_fire = match raw.string("Paper.FireOverride") {
            Some("TRUE") => Some(true),
            Some("FALSE") => Some(false),
            Some(_) => None,
            None => raw.boolean("HasVisualFire"),
        };
        Self {
            invulnerable: flag("Invulnerable"),
            custom_name: raw
                .get("CustomName")
                .and_then(|tag| plank_protocol::text::from_nbt(tag).ok()),
            custom_name_visible: flag("CustomNameVisible"),
            silent: flag("Silent"),
            no_gravity: flag("NoGravity"),
            glowing: flag("Glowing"),
            invisible: flag("Bukkit.invisible"),
            visual_fire,
            team_joined: false,
            post_effects: raw
                .list("post_effects")
                .unwrap_or_default()
                .iter()
                .filter_map(|tag| match tag {
                    Tag::String(id) => Identifier::parse(id).ok(),
                    _ => None,
                })
                .collect(),
        }
    }

    /// The keys of the official save that follow from these values: `Invulnerable` is always
    /// written, the visual fire in Paper's two keys.
    pub fn write(&self, doc: &mut Compound) {
        doc.insert("Invulnerable", self.invulnerable);
        if let Some(fire) = self.visual_fire {
            doc.insert("Paper.FireOverride", if fire { "TRUE" } else { "FALSE" });
            if fire {
                doc.insert("HasVisualFire", true);
            }
        }
        if !doc.contains_key("post_effects") {
            doc.insert("post_effects", Tag::List(Vec::new()));
        }
    }
}
