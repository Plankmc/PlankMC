//! Sign block entities: editor, text updates and applicators (D15, BI §6.2).
//!
//! A sign's text lives in its saved compound (`front_text`, `back_text`, `is_waxed`; each
//! text is `{messages: [4 components], color, has_glowing_text}`, plus `filtered_messages`
//! only when they differ, which never happens without a text filter). Plank edits that
//! compound in place and queues the block for the broadcast, which sends `block_update` and
//! `block_entity_data` to every viewer.
//!
//! The editor right (`playerWhoMayEdit`) is kept per sign in [`SignEditors`]; like Paper it
//! never expires by distance (Paper removed the sign ticker), only when the text is accepted
//! or the sign goes.

use std::collections::HashMap;

use plank_items::components::text::decode_component;
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};
use plank_types::text::ClickEvent;
use plank_types::{BlockPos, Vec3};

use super::families::attach::sign_y_rotation;
use super::families::{Family, family};
use crate::world::BlockWorld;
use crate::world::events::{SoundSource, WorldEvent};

/// Level event of honeycomb waxing (`LevelEvent.PARTICLES_AND_SOUND_WAX_ON`).
pub const LEVEL_EVENT_WAX_ON: i32 = 3003;
/// The sound of honeycomb waxing.
pub const WAX_ON_SOUND: &str = "minecraft:item.honeycomb.wax_on";

/// The 16 dye colours, in `DyeColor` order.
pub const DYE_COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// Whether `state` is a sign of any kind (standing, wall, hanging).
pub fn is_sign(state: u16) -> bool {
    matches!(
        family(state),
        Family::StandingSign
            | Family::WallSign
            | Family::CeilingHangingSign
            | Family::WallHangingSign
    )
}

/// Whether `state` is a hanging sign.
pub fn is_hanging_sign(state: u16) -> bool {
    matches!(
        family(state),
        Family::CeilingHangingSign | Family::WallHangingSign
    )
}

/// One empty side: four empty lines, black, not glowing.
pub fn empty_text() -> Compound {
    Compound::new()
        .with("has_glowing_text", Tag::Byte(0))
        .with("color", "black")
        .with("messages", Tag::List(vec![Tag::String(String::new()); 4]))
}

/// The custom fields of a fresh sign (`SignBlockEntity.saveAdditional`).
pub fn empty_sign_fields() -> Compound {
    Compound::new()
        .with("front_text", Tag::Compound(empty_text()))
        .with("back_text", Tag::Compound(empty_text()))
        .with("is_waxed", Tag::Byte(0))
}

/// The key of a side's text.
pub const fn side_key(front: bool) -> &'static str {
    if front { "front_text" } else { "back_text" }
}

/// The text compound of one side (the empty text when missing).
pub fn text(sign: &Compound, front: bool) -> Compound {
    sign.compound(side_key(front))
        .cloned()
        .unwrap_or_else(empty_text)
}

/// `isWaxed`.
pub fn is_waxed(sign: &Compound) -> bool {
    sign.byte("is_waxed").is_some_and(|b| b != 0)
}

/// `allow_op_features`: whether the sign's click actions may run.
pub fn allows_op_features(sign: &Compound) -> bool {
    sign.boolean("allow_op_features") == Some(true)
}

/// The click events of one side, in line order: each line's own style, not its children's.
pub fn click_events(sign: &Compound, front: bool) -> Vec<ClickEvent> {
    text(sign, front)
        .list("messages")
        .unwrap_or_default()
        .iter()
        .filter_map(|line| decode_component(&NbtOps, line, 0).ok()?.style.click_event)
        .collect()
}

/// Content keys of a text component other than plain `text`.
const NON_LITERAL: [&str; 6] = ["translate", "score", "selector", "keybind", "nbt", "object"];

/// Whether a text component (as NBT) renders to an empty string.
fn component_is_empty(component: &Tag) -> bool {
    match component {
        Tag::String(s) => s.is_empty(),
        Tag::Compound(c) => {
            c.string("text").is_none_or(str::is_empty)
                && c.list("extra").is_none_or(<[Tag]>::is_empty)
                && !NON_LITERAL.iter().any(|k| c.get(k).is_some())
        }
        Tag::List(items) => items.iter().all(component_is_empty),
        _ => false,
    }
}

/// `SignText.hasMessage`: some line renders to a non-empty string.
pub fn has_message(text: &Compound) -> bool {
    text.list("messages")
        .is_some_and(|lines| lines.iter().any(|line| !component_is_empty(line)))
}

/// `SignBlock.hasEditableText`: every line is empty or plain literal text.
pub fn has_editable_text(text: &Compound) -> bool {
    text.list("messages").is_none_or(|lines| {
        lines.iter().all(|line| match line {
            Tag::String(_) => true,
            Tag::Compound(c) => !NON_LITERAL.iter().any(|k| c.get(k).is_some()),
            _ => component_is_empty(line),
        })
    })
}

/// Who may edit which sign (`SignBlockEntity.playerWhoMayEdit`).
#[derive(Debug, Default, Clone)]
pub struct SignEditors {
    editors: HashMap<BlockPos, u128>,
}

impl SignEditors {
    /// No sign is being edited.
    pub fn new() -> Self {
        Self::default()
    }

    /// `setAllowedPlayerEditor(player)`.
    pub fn allow(&mut self, pos: BlockPos, player: u128) {
        self.editors.insert(pos, player);
    }

    /// `setAllowedPlayerEditor(null)`.
    pub fn clear(&mut self, pos: BlockPos) {
        self.editors.remove(&pos);
    }

    /// Whether no sign has an editor.
    pub fn is_empty(&self) -> bool {
        self.editors.is_empty()
    }

    /// Keeps the claims `keep` accepts (`SignBlockEntity.tick` clearing a stale editor).
    pub fn retain(&mut self, mut keep: impl FnMut(BlockPos, u128) -> bool) {
        self.editors.retain(|pos, player| keep(*pos, *player));
    }

    /// `getPlayerWhoMayEdit`.
    pub fn editor(&self, pos: BlockPos) -> Option<u128> {
        self.editors.get(&pos).copied()
    }

    /// `otherPlayerIsEditingSign`.
    pub fn other_is_editing(&self, pos: BlockPos, player: u128) -> bool {
        self.editor(pos).is_some_and(|editor| editor != player)
    }

    /// Forgets the rights of signs that are gone (the right lives in the block entity, which
    /// leaves with the block) and of players who are not `online` any more. The rights of
    /// players who are `away`, in another level than `world`, stay: their signs are there.
    pub fn retain_existing(
        &mut self,
        world: &dyn BlockWorld,
        online: &dyn Fn(u128) -> bool,
        away: &dyn Fn(u128) -> bool,
    ) {
        self.editors.retain(|pos, player| {
            away(*player)
                || (online(*player) && world.is_loaded(*pos) && is_sign(world.state(*pos)))
        });
    }
}

/// The sign's hitbox centre relative to its block (`getSignHitboxCenterPosition`): the
/// centre of a wall sign's outline, the block centre otherwise.
fn hitbox_center(state: u16) -> [f64; 3] {
    if matches!(family(state), Family::WallSign | Family::WallHangingSign)
        && let Some(physics) = plank_data::physics::state(state)
    {
        let outline = physics.outline_shape();
        if !outline.is_empty() {
            let mut min = [f64::MAX; 3];
            let mut max = [f64::MIN; 3];
            for b in outline {
                for axis in 0..3 {
                    min[axis] = min[axis].min(b[axis]);
                    max[axis] = max[axis].max(b[axis + 3]);
                }
            }
            return [0, 1, 2].map(|a| f64::midpoint(min[a], max[a]));
        }
    }
    [0.5, 0.5, 0.5]
}

/// `Mth.wrapDegrees` for floats.
fn wrap_degrees(value: f32) -> f32 {
    let mut v = value % 360.0;
    if v >= 180.0 {
        v -= 360.0;
    }
    if v < -180.0 {
        v += 360.0;
    }
    v
}

/// `SignBlockEntity.isFacingFrontText`: the player stands within 90° of the front.
pub fn is_facing_front(state: u16, pos: BlockPos, player: Vec3) -> bool {
    let offset = hitbox_center(state);
    let dx = player.x - (f64::from(pos.x) + offset[0]);
    let dz = player.z - (f64::from(pos.z) + offset[2]);
    let sign_angle = sign_y_rotation(state);
    #[allow(clippy::cast_possible_truncation)]
    let player_angle =
        (crate::util::mth::atan2(dz, dx) * 180.0 / f64::from(std::f32::consts::PI)) as f32 - 90.0;
    wrap_degrees(player_angle - sign_angle).abs() <= 90.0
}

/// `MAX_SIGN_LINE_LENGTH`: Paper's `Paper.maxSignLength` (80 by default), the application
/// limit on a raw sign line before its formatting is stripped.
pub const MAX_SIGN_LINE_LENGTH: usize = 80;

/// The line limiter of `ServerGamePacketListenerImpl.handleSignUpdate`: keeps the first
/// [`MAX_SIGN_LINE_LENGTH`] code points of a raw line (a code point can be two UTF-16 units,
/// so the cut is by code point, not by unit or byte).
pub fn limit_sign_line(line: &str) -> &str {
    line.char_indices()
        .nth(MAX_SIGN_LINE_LENGTH)
        .map_or(line, |(end, _)| &line[..end])
}

/// `ChatFormatting.stripFormatting`: removes `§` followed by a formatting code.
pub fn strip_formatting(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '§'
            && let Some(&code) = chars.peek()
            && matches!(code.to_ascii_lowercase(), '0'..='9' | 'a'..='f' | 'k'..='o' | 'r')
        {
            chars.next();
            continue;
        }
        out.push(c);
    }
    out
}

/// Style keys of a text component.
const STYLE_KEYS: [&str; 11] = [
    "color",
    "font",
    "bold",
    "italic",
    "underlined",
    "strikethrough",
    "obfuscated",
    "shadow_color",
    "insertion",
    "click_event",
    "hover_event",
];

/// A literal line with the style of the line it replaces (`Component.literal(raw)
/// .setStyle(old.getStyle())`).
fn styled_line(old: Option<&Tag>, raw: &str) -> Tag {
    let style: Vec<(String, Tag)> = match old {
        Some(Tag::Compound(c)) => c
            .iter()
            .filter(|(k, _)| STYLE_KEYS.contains(k))
            .map(|(k, v)| (k.to_owned(), v.clone()))
            .collect(),
        _ => Vec::new(),
    };
    if style.is_empty() {
        return Tag::String(raw.to_owned());
    }
    let mut c = Compound::new().with("text", raw);
    for (k, v) in style {
        c.insert(k, v);
    }
    Tag::Compound(c)
}

/// Why a `sign_update` was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignUpdateRefusal {
    /// No sign block entity at the position (nothing is sent back).
    NoSign,
    /// Waxed, or the player is not the allowed editor (Paper resends the sign).
    NotEditable,
}

/// `SignBlockEntity.updateSignText`: the lines (formatting codes already stripped by the
/// caller with [`strip_formatting`]) replace one side's text when the sign is not waxed and
/// `player` may edit it; then the editor right is cleared and the block is queued for the
/// broadcast.
pub fn update_sign_text(
    world: &mut dyn BlockWorld,
    editors: &mut SignEditors,
    pos: BlockPos,
    player: u128,
    front: bool,
    lines: &[String; 4],
) -> Result<(), SignUpdateRefusal> {
    if !world.is_loaded(pos) || !is_sign(world.state(pos)) {
        return Err(SignUpdateRefusal::NoSign);
    }
    let Some(entity) = world.block_entity(pos) else {
        return Err(SignUpdateRefusal::NoSign);
    };
    if is_waxed(&entity.nbt) || editors.editor(pos) != Some(player) {
        return Err(SignUpdateRefusal::NotEditable);
    }
    let mut side = text(&entity.nbt, front);
    let old_lines: Vec<Tag> = side.list("messages").map_or_else(Vec::new, <[Tag]>::to_vec);
    let new_lines: Vec<Tag> = lines
        .iter()
        .enumerate()
        .map(|(i, raw)| styled_line(old_lines.get(i), raw))
        .collect();
    side.insert("messages", Tag::List(new_lines));
    side.remove("filtered_messages");
    if let Some(entity) = world.block_entity_mut(pos) {
        entity.nbt.insert(side_key(front), Tag::Compound(side));
    }
    editors.clear(pos);
    world.block_changed(pos);
    Ok(())
}

/// A sign applicator (`SignApplicator`): dyes, glow ink sacs, ink sacs and honeycomb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applicator {
    /// A dye of this colour.
    Dye(&'static str),
    /// Glow ink sac: glowing text.
    GlowInkSac,
    /// Ink sac: no glowing text.
    InkSac,
    /// Honeycomb: wax.
    Honeycomb,
}

impl Applicator {
    /// The applicator of an item, if it is one.
    pub fn of_item(item: &str) -> Option<Self> {
        let path = item.strip_prefix("minecraft:")?;
        Some(match path {
            "glow_ink_sac" => Self::GlowInkSac,
            "ink_sac" => Self::InkSac,
            "honeycomb" => Self::Honeycomb,
            _ => {
                let color = path.strip_suffix("_dye")?;
                Self::Dye(DYE_COLORS.iter().find(|c| **c == color)?)
            }
        })
    }
}

/// The `minecraft:sound_event` id of `name`.
pub fn sound_id(name: &str) -> Option<u32> {
    plank_data::registry::static_registry("minecraft:sound_event")?.id_of(name)
}

/// `level.playSound(null, pos, sound, BLOCKS, 1, 1)`: heard by everyone in range.
pub fn play_block_sound(world: &mut dyn BlockWorld, pos: BlockPos, sound: &str) {
    if let Some(sound) = sound_id(sound) {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
    }
}

/// `canApplyToSign` and `tryApplyToSign`: applies `applicator` to one side of the sign at
/// `pos`. Returns whether it changed the sign (the item is then consumed). Dyes and ink
/// need a message on that side; honeycomb waxes any sign.
pub fn apply(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    front: bool,
    applicator: Applicator,
) -> bool {
    let Some(entity) = world.block_entity(pos) else {
        return false;
    };
    let waxed = is_waxed(&entity.nbt);
    let mut side = text(&entity.nbt, front);
    let (changed, sound) = match applicator {
        Applicator::Honeycomb => (!waxed, None),
        _ if !has_message(&side) => (false, None),
        Applicator::Dye(color) => {
            let changed = side.string("color") != Some(color);
            side.insert("color", color);
            (changed, Some("minecraft:item.dye.use"))
        }
        Applicator::GlowInkSac | Applicator::InkSac => {
            let glow = applicator == Applicator::GlowInkSac;
            let changed = (side.byte("has_glowing_text").unwrap_or(0) != 0) != glow;
            side.insert("has_glowing_text", Tag::Byte(i8::from(glow)));
            let sound = if glow {
                "minecraft:item.glow_ink_sac.use"
            } else {
                "minecraft:item.ink_sac.use"
            };
            (changed, Some(sound))
        }
    };
    if !changed {
        return false;
    }
    if let Some(entity) = world.block_entity_mut(pos) {
        if applicator == Applicator::Honeycomb {
            entity.nbt.insert("is_waxed", Tag::Byte(1));
        } else {
            entity.nbt.insert(side_key(front), Tag::Compound(side));
        }
    }
    world.block_changed(pos);
    if let Some(sound) = sound {
        play_block_sound(world, pos, sound);
    } else {
        world.context().events.push(WorldEvent::LevelEvent {
            event: LEVEL_EVENT_WAX_ON,
            pos,
            data: 0,
            global: false,
            except: None,
        });
        play_block_sound(world, pos, WAX_ON_SOUND);
    }
    true
}

/// The "waxed sign" refusal sound of a sign.
pub fn waxed_fail_sound(state: u16) -> &'static str {
    if is_hanging_sign(state) {
        "minecraft:block.hanging_sign.waxed_interact_fail"
    } else {
        "minecraft:block.sign.waxed_interact_fail"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_codes_are_stripped() {
        assert_eq!(strip_formatting("§aHello §lworld§r!"), "Hello world!");
        assert_eq!(strip_formatting("50§ off"), "50§ off");
        assert_eq!(strip_formatting("§"), "§");
    }

    /// Paper's application limit counts code points (UTF-16 surrogate pairs included), not
    /// bytes or UTF-16 units.
    #[test]
    fn sign_lines_keep_eighty_code_points() {
        assert_eq!(limit_sign_line("short"), "short");
        assert_eq!(limit_sign_line(&"a".repeat(80)), "a".repeat(80));
        assert_eq!(limit_sign_line(&"a".repeat(81)), "a".repeat(80));
        assert_eq!(limit_sign_line(&"é".repeat(81)), "é".repeat(80));
    }

    #[test]
    fn empty_sign_has_no_message_and_is_editable() {
        let fields = empty_sign_fields();
        let front = text(&fields, true);
        assert!(!has_message(&front));
        assert!(has_editable_text(&front));
        assert!(!is_waxed(&fields));
        let old = Tag::Compound(Compound::new().with("text", "x").with("color", "red"));
        let Tag::Compound(c) = styled_line(Some(&old), "y") else {
            panic!("a styled line is a compound")
        };
        assert_eq!(c.string("text"), Some("y"));
        assert_eq!(c.string("color"), Some("red"));
        assert_eq!(
            styled_line(Some(&Tag::String("a".into())), "b"),
            Tag::String("b".into())
        );
    }

    #[test]
    fn applicators_by_item() {
        assert_eq!(
            Applicator::of_item("minecraft:red_dye"),
            Some(Applicator::Dye("red"))
        );
        assert_eq!(
            Applicator::of_item("minecraft:honeycomb"),
            Some(Applicator::Honeycomb)
        );
        assert_eq!(Applicator::of_item("minecraft:stone"), None);
        assert!(sound_id("minecraft:item.dye.use").is_some());
        assert!(sound_id("minecraft:block.sign.waxed_interact_fail").is_some());
    }

    #[test]
    fn front_is_the_side_the_rotation_faces() {
        // A standing sign with rotation 0 faces south (+z).
        let sign = plank_data::blocks::block("minecraft:oak_sign")
            .unwrap()
            .state_with(&[("rotation", "0")])
            .unwrap();
        let pos = BlockPos::new(0, 0, 0);
        assert!(is_facing_front(sign, pos, Vec3::new(0.5, 0.0, 3.0)));
        assert!(!is_facing_front(sign, pos, Vec3::new(0.5, 0.0, -3.0)));
    }
}
