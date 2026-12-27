//! The block, item and text display entities.
//!
//! A display is a model the client draws: the server keeps its settings, saves them and syncs
//! them, and never moves, scales or interpolates anything itself. [`Display`] is the typed
//! form of those settings.
//!
//! [`Display::read`] loads a whole saved compound: a key that is missing or unreadable takes
//! its default, except the text of a text display, which keeps its value. The new text waits
//! in [`TextContent::pending`] until [`Display::resolve_text`] resolves its selectors,
//! scores and NBT values. [`Display::write`] gives the saved form, in the server's key order.
//! [`Display::sync_loaded`] mirrors the settings into the synced data after a load,
//! [`Display::sync`] after any other change.

use plank_items::ItemStack;
use plank_items::codec::Codec;
use plank_items::components::text::{decode_component, encode_component};
use plank_items::ops::NbtOps;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;
use plank_types::text::TextComponent;

use super::EntityBase;
use super::data::{self, DataValue, float_bytes, sync_air_and_name, var_long};
use super::nbt::{read_state_tag, state_tag};
use super::transformation::Transformation;

/// The `billboard` names, in id order.
pub const BILLBOARDS: [&str; 4] = ["fixed", "vertical", "horizontal", "center"];

/// The `item_display` names, in id order.
pub const ITEM_CONTEXTS: [&str; 10] = [
    "none",
    "thirdperson_lefthand",
    "thirdperson_righthand",
    "firstperson_lefthand",
    "firstperson_righthand",
    "head",
    "gui",
    "ground",
    "fixed",
    "on_shelf",
];

/// The longest interpolation of position and rotation, `teleport_duration`.
pub const MAX_TELEPORT_DURATION: i32 = 59;
/// A text display's default line width.
pub const DEFAULT_LINE_WIDTH: i32 = 200;
/// A text display's default background colour (ARGB).
pub const DEFAULT_BACKGROUND: i32 = 0x4000_0000;

/// Text flag: `shadow`.
pub const FLAG_SHADOW: u8 = 1;
/// Text flag: `see_through`.
pub const FLAG_SEE_THROUGH: u8 = 2;
/// Text flag: `default_background`.
pub const FLAG_DEFAULT_BACKGROUND: u8 = 4;
/// Text flag: left alignment.
pub const FLAG_ALIGN_LEFT: u8 = 8;
/// Text flag: right alignment.
pub const FLAG_ALIGN_RIGHT: u8 = 16;

/// The keys of one kind of display: the ones every display owns, then its own.
macro_rules! display_keys {
    ($($own:literal),*) => {
        &[
            "transformation",
            "billboard",
            "interpolation_duration",
            "start_interpolation",
            "teleport_duration",
            "view_range",
            "shadow_radius",
            "shadow_strength",
            "width",
            "height",
            "glow_color_override",
            "brightness",
            $($own),*
        ]
    };
}

/// A `brightness` override: light levels from 0 to 15.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Brightness {
    /// The block light.
    pub block: u8,
    /// The sky light.
    pub sky: u8,
}

impl Brightness {
    /// The synced form: block light times 16 plus sky light times 2^20.
    pub fn packed(self) -> i32 {
        i32::from(self.block) << 4 | i32::from(self.sky) << 20
    }

    fn decode(tag: &Tag) -> Option<Self> {
        let parts = tag.as_compound()?;
        let level = |key| {
            let level = codec_int(parts.get(key)?)?;
            u8::try_from(level).ok().filter(|&level| level <= 15)
        };
        Some(Self {
            block: level("block")?,
            sky: level("sky")?,
        })
    }
}

/// An integer as a codec reads it: a fraction is cut towards zero.
#[allow(clippy::cast_possible_truncation, reason = "Java's (int) cast")]
fn codec_int(tag: &Tag) -> Option<i32> {
    match *tag {
        Tag::Float(v) => Some(v as i32),
        Tag::Double(v) => Some(v as i32),
        _ => tag.to_int(),
    }
}

/// What a text display shows.
#[derive(Debug, Clone, PartialEq)]
pub struct TextContent {
    /// The resolved text, the one synced.
    pub text: TextComponent,
    /// A loaded `text` not yet resolved; it is saved as it is until then.
    pub pending: Option<Tag>,
    /// Where the waiting text was loaded, as position and `(pitch, yaw)`: its selectors are
    /// read from there (a summon loads the entity before it moves it into place).
    pub loaded_at: (Vec3, (f32, f32)),
    /// `line_width`.
    pub line_width: i32,
    /// `background`.
    pub background: i32,
    /// `text_opacity`.
    pub opacity: i8,
    /// The `FLAG_*` bits.
    pub flags: u8,
}

impl Default for TextContent {
    fn default() -> Self {
        Self {
            text: TextComponent::text(""),
            pending: None,
            loaded_at: (Vec3::ZERO, (0.0, 0.0)),
            line_width: DEFAULT_LINE_WIDTH,
            background: DEFAULT_BACKGROUND,
            opacity: -1,
            flags: 0,
        }
    }
}

/// What the three kinds of display add to the common settings.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    /// `block_display`: a block state.
    Block(u16),
    /// `item_display`.
    Item {
        /// `item`.
        stack: ItemStack,
        /// `item_display`, the model context: an index into [`ITEM_CONTEXTS`].
        context: u8,
    },
    /// `text_display`.
    Text(Box<TextContent>),
}

/// A display entity's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    /// `transformation`.
    pub transformation: Transformation,
    /// `start_interpolation`: synced but never saved.
    pub start_interpolation: i32,
    /// `interpolation_duration`.
    pub interpolation_duration: i32,
    /// `teleport_duration`.
    pub teleport_duration: i32,
    /// `billboard`, an index into [`BILLBOARDS`].
    pub billboard: u8,
    /// `brightness`, absent for the light of the world.
    pub brightness: Option<Brightness>,
    /// `view_range`.
    pub view_range: f32,
    /// `shadow_radius`.
    pub shadow_radius: f32,
    /// `shadow_strength`.
    pub shadow_strength: f32,
    /// `width`, of the culling box only.
    pub width: f32,
    /// `height`, of the culling box only.
    pub height: f32,
    /// `glow_color_override`, -1 for none.
    pub glow_color_override: i32,
    /// The kind's own settings.
    pub content: Content,
}

impl Display {
    /// A new display with `content`.
    pub fn new(content: Content) -> Self {
        Self {
            transformation: Transformation::IDENTITY,
            start_interpolation: 0,
            interpolation_duration: 0,
            teleport_duration: 0,
            billboard: 0,
            brightness: None,
            view_range: 1.0,
            shadow_radius: 0.0,
            shadow_strength: 1.0,
            width: 0.0,
            height: 0.0,
            glow_color_override: -1,
            content,
        }
    }

    /// A new display of the entity type `name`; `None` for a type that is no display.
    pub fn of_type(name: &str) -> Option<Self> {
        Some(Self::new(match name {
            "minecraft:block_display" => Content::Block(0),
            "minecraft:item_display" => Content::Item {
                stack: ItemStack::EMPTY,
                context: 0,
            },
            "minecraft:text_display" => Content::Text(Box::default()),
            _ => return None,
        }))
    }

    /// The saved keys this display owns, besides the common entity keys.
    pub const fn keys(&self) -> &'static [&'static str] {
        match self.content {
            Content::Block(_) => display_keys!("block_state"),
            Content::Item { .. } => display_keys!("item", "item_display"),
            Content::Text(_) => display_keys!(
                "text",
                "line_width",
                "background",
                "text_opacity",
                "shadow",
                "see_through",
                "default_background",
                "alignment"
            ),
        }
    }

    /// Loads `stored`; see the module documentation.
    pub fn read(&mut self, stored: &Compound) {
        let float = |key, default| stored.float(key).unwrap_or(default);
        self.transformation = stored
            .get("transformation")
            .and_then(Transformation::decode)
            .unwrap_or_default();
        self.interpolation_duration = stored.int("interpolation_duration").unwrap_or(0);
        self.start_interpolation = stored.int("start_interpolation").unwrap_or(0);
        self.teleport_duration = stored
            .int("teleport_duration")
            .unwrap_or(0)
            .clamp(0, MAX_TELEPORT_DURATION);
        self.billboard = named(stored, "billboard", &BILLBOARDS).unwrap_or(0);
        self.view_range = float("view_range", 1.0);
        self.shadow_radius = float("shadow_radius", 0.0);
        self.shadow_strength = float("shadow_strength", 1.0);
        self.width = float("width", 0.0);
        self.height = float("height", 0.0);
        self.glow_color_override = stored.int("glow_color_override").unwrap_or(-1);
        self.brightness = stored.get("brightness").and_then(Brightness::decode);
        match &mut self.content {
            Content::Block(state) => {
                *state = stored
                    .get("block_state")
                    .and_then(read_state_tag)
                    .unwrap_or(0);
            }
            Content::Item { stack, context } => {
                *stack = stored
                    .get("item")
                    .and_then(|item| ItemStack::decode(&NbtOps, item).ok())
                    .unwrap_or(ItemStack::EMPTY);
                *context = named(stored, "item_display", &ITEM_CONTEXTS).unwrap_or(0);
            }
            Content::Text(text) => read_text(text, stored),
        }
    }

    /// The loaded text of a text display that is not resolved yet, with where it was loaded
    /// ([`TextContent::loaded_at`]).
    pub fn pending_text(&self) -> Option<(&Tag, Vec3, (f32, f32))> {
        let Content::Text(content) = &self.content else {
            return None;
        };
        let (pos, rot) = content.loaded_at;
        Some((content.pending.as_ref()?, pos, rot))
    }

    /// The stack of an item display, its one slot.
    pub const fn item(&self) -> Option<&ItemStack> {
        match &self.content {
            Content::Item { stack, .. } => Some(stack),
            Content::Block(_) | Content::Text(_) => None,
        }
    }

    /// Shows `item` in an item display and syncs it; a stack that is set is sent again even
    /// when it equals the one before. `false` for another kind of display.
    pub fn set_item(&mut self, base: &mut EntityBase, item: ItemStack) -> bool {
        let Content::Item { stack, .. } = &mut self.content else {
            return false;
        };
        *stack = item;
        self.sync(base);
        self.resend_stack(base);
        true
    }

    /// Marks a non-empty stack for sending: a stack is told apart by identity, not value.
    fn resend_stack(&self, base: &mut EntityBase) {
        if self.item().is_some_and(|stack| !stack.is_empty())
            && let Some(index) = data::index(base.type_id, "DATA_ITEM_STACK_ID")
        {
            base.data.mark_dirty(index);
        }
    }

    /// Resolves a loaded text that is waiting: `resolve` gives the text to show, or `None`
    /// to keep the one shown before.
    pub fn resolve_text(&mut self, resolve: impl FnOnce(&Tag) -> Option<TextComponent>) {
        if let Content::Text(content) = &mut self.content
            && let Some(pending) = content.pending.take()
            && let Some(text) = resolve(&pending)
        {
            content.text = text;
        }
    }

    /// Writes the display's keys into `out`, after the common entity keys.
    pub fn write(&self, out: &mut Compound) {
        // A zero of either sign is saved as positive zero.
        let float = |v: f32| Tag::Float(if v == 0.0 { 0.0 } else { v });
        out.insert("transformation", self.transformation.encode());
        out.insert("billboard", name_tag(&BILLBOARDS, self.billboard));
        out.insert("interpolation_duration", self.interpolation_duration);
        out.insert("teleport_duration", self.teleport_duration);
        out.insert("view_range", float(self.view_range));
        out.insert("shadow_radius", float(self.shadow_radius));
        out.insert("shadow_strength", float(self.shadow_strength));
        out.insert("width", float(self.width));
        out.insert("height", float(self.height));
        out.insert("glow_color_override", self.glow_color_override);
        if let Some(Brightness { block, sky }) = self.brightness {
            out.insert(
                "brightness",
                Compound::new()
                    .with("block", i32::from(block))
                    .with("sky", i32::from(sky)),
            );
        }
        match &self.content {
            Content::Block(state) => {
                out.insert("block_state", state_tag(*state));
            }
            Content::Item { stack, context } => {
                if !stack.is_empty()
                    && let Ok(item) = stack.to_nbt()
                {
                    out.insert("item", item);
                }
                out.insert("item_display", name_tag(&ITEM_CONTEXTS, *context));
            }
            Content::Text(text) => write_text(text, out),
        }
    }

    /// Mirrors the settings into the synced data of `base`; only what changed gets dirty.
    pub fn sync(&self, base: &mut EntityBase) {
        sync_air_and_name(base);
        let type_id = base.type_id;
        let slot = |name| data::index(type_id, name);
        let ints = [
            (
                "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID",
                self.start_interpolation,
            ),
            (
                "DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID",
                self.interpolation_duration,
            ),
            (
                "DATA_POS_ROT_INTERPOLATION_DURATION_ID",
                self.teleport_duration,
            ),
            (
                "DATA_BRIGHTNESS_OVERRIDE_ID",
                self.brightness.map_or(-1, Brightness::packed),
            ),
            ("DATA_GLOW_COLOR_OVERRIDE_ID", self.glow_color_override),
        ];
        for (name, value) in ints {
            if let Some(index) = slot(name) {
                base.data.set_typed(type_id, index, DataValue::Int(value));
            }
        }
        if let Some(index) = slot("DATA_BILLBOARD_RENDER_CONSTRAINTS_ID") {
            let billboard = DataValue::Byte(self.billboard);
            base.data.set_typed(type_id, index, billboard);
        }
        let floats = [
            ("DATA_VIEW_RANGE_ID", self.view_range),
            ("DATA_SHADOW_RADIUS_ID", self.shadow_radius),
            ("DATA_SHADOW_STRENGTH_ID", self.shadow_strength),
            ("DATA_WIDTH_ID", self.width),
            ("DATA_HEIGHT_ID", self.height),
        ];
        for (name, value) in floats {
            if let Some(index) = slot(name) {
                base.data.set_float(type_id, index, value);
            }
        }
        let t = &self.transformation;
        let vectors = [
            ("DATA_TRANSLATION_ID", float_bytes(&t.translation)),
            ("DATA_SCALE_ID", float_bytes(&t.scale)),
            (
                "DATA_LEFT_ROTATION_ID",
                float_bytes(&t.left_rotation.to_array()),
            ),
            (
                "DATA_RIGHT_ROTATION_ID",
                float_bytes(&t.right_rotation.to_array()),
            ),
        ];
        for (name, bytes) in vectors {
            if let Some(index) = slot(name) {
                base.data.set_encoded(type_id, index, bytes);
            }
        }
        match &self.content {
            Content::Block(state) => {
                if let Some(index) = slot("DATA_BLOCK_STATE_ID") {
                    let state = var_long(i64::from(*state));
                    base.data.set_encoded(type_id, index, state);
                }
            }
            Content::Item { stack, context } => {
                if let Some(index) = slot("DATA_ITEM_STACK_ID")
                    && let Ok(bytes) = plank_items::viewed::encode_viewed_stack(stack)
                {
                    base.data.set_encoded(type_id, index, bytes);
                }
                if let Some(index) = slot("DATA_ITEM_DISPLAY_ID") {
                    base.data
                        .set_typed(type_id, index, DataValue::Byte(*context));
                }
            }
            Content::Text(text) => sync_text(text, base),
        }
    }

    /// [`sync`](Self::sync) after a load: the interpolation start is sent again even when
    /// unchanged, and so is a stack, which a load always makes anew.
    pub fn sync_loaded(&self, base: &mut EntityBase) {
        self.sync(base);
        let type_id = base.type_id;
        if let Some(index) = data::index(
            type_id,
            "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID",
        ) {
            base.data.mark_dirty(index);
        }
        self.resend_stack(base);
    }
}

/// The position in `names` of the string at `key`.
fn named(stored: &Compound, key: &str, names: &[&str]) -> Option<u8> {
    let name = stored.string(key)?;
    let id = names.iter().position(|&known| known == name)?;
    u8::try_from(id).ok()
}

/// The name of `id` as a string tag (the first name for an id out of range).
fn name_tag(names: &[&str], id: u8) -> Tag {
    let name = names.get(usize::from(id)).or_else(|| names.first());
    Tag::String(name.copied().unwrap_or_default().to_owned())
}

fn read_text(content: &mut TextContent, stored: &Compound) {
    content.line_width = stored.int("line_width").unwrap_or(DEFAULT_LINE_WIDTH);
    content.opacity = stored.byte("text_opacity").unwrap_or(-1);
    content.background = stored.int("background").unwrap_or(DEFAULT_BACKGROUND);
    let mut flags = 0;
    for (key, flag) in [
        ("shadow", FLAG_SHADOW),
        ("see_through", FLAG_SEE_THROUGH),
        ("default_background", FLAG_DEFAULT_BACKGROUND),
    ] {
        if stored.boolean(key).unwrap_or(false) {
            flags |= flag;
        }
    }
    flags |= match stored.string("alignment") {
        Some("left") => FLAG_ALIGN_LEFT,
        Some("right") => FLAG_ALIGN_RIGHT,
        _ => 0,
    };
    content.flags = flags;
    if let Some(text) = stored.get("text")
        && decode_component(&NbtOps, text, 0).is_ok()
    {
        content.pending = Some(text.clone());
        let number = |key, i| {
            stored
                .numbers(key)
                .and_then(|values| values.get(i).copied())
                .unwrap_or(0.0)
        };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a saved rotation is floats"
        )]
        let rot = (number("Rotation", 1) as f32, number("Rotation", 0) as f32);
        content.loaded_at = (
            Vec3::new(number("Pos", 0), number("Pos", 1), number("Pos", 2)),
            rot,
        );
    }
}

fn write_text(content: &TextContent, out: &mut Compound) {
    let text = content
        .pending
        .clone()
        .or_else(|| encode_component(&NbtOps, &content.text).ok());
    if let Some(text) = text {
        out.insert("text", text);
    }
    out.insert("line_width", content.line_width);
    out.insert("background", content.background);
    out.insert("text_opacity", Tag::Byte(content.opacity));
    for (key, flag) in [
        ("shadow", FLAG_SHADOW),
        ("see_through", FLAG_SEE_THROUGH),
        ("default_background", FLAG_DEFAULT_BACKGROUND),
    ] {
        out.insert(key, content.flags & flag != 0);
    }
    let alignment = if content.flags & FLAG_ALIGN_LEFT != 0 {
        "left"
    } else if content.flags & FLAG_ALIGN_RIGHT != 0 {
        "right"
    } else {
        "center"
    };
    out.insert("alignment", Tag::String(alignment.to_owned()));
}

fn sync_text(content: &TextContent, base: &mut EntityBase) {
    let type_id = base.type_id;
    let slot = |name| data::index(type_id, name);
    if let Some(index) = slot("DATA_TEXT_ID")
        && let Ok(tag) = encode_component(&NbtOps, &content.text)
        && let Ok(bytes) = plank_nbt::to_network_bytes(&tag)
    {
        base.data.set_encoded(type_id, index, bytes);
    }
    let values = [
        ("DATA_LINE_WIDTH_ID", DataValue::Int(content.line_width)),
        (
            "DATA_BACKGROUND_COLOR_ID",
            DataValue::Int(content.background),
        ),
        (
            "DATA_TEXT_OPACITY_ID",
            DataValue::Byte(content.opacity.cast_unsigned()),
        ),
        ("DATA_STYLE_FLAGS_ID", DataValue::Byte(content.flags)),
    ];
    for (name, value) in values {
        if let Some(index) = slot(name) {
            base.data.set_typed(type_id, index, value);
        }
    }
}

#[cfg(test)]
mod tests;
