//! Maps (`MapItem`, `MapItemSavedData`, `MapIndex`): the saved map data, its colours, the
//! decorations, and the per-viewer update patches sent to clients.
//!
//! * [`MapData`] is the saved part of a map (`data/maps/<id>.dat` in a world): its centre,
//!   dimension, scale, tracking flags, lock, the 128x128 colour bytes, and the banner and frame
//!   markers. [`MapIndex`] is the map id counter (`data/maps/last_id.dat`).
//! * [`MapRuntime`] is the live part that is never saved: the decorations and, per player
//!   holding the map, the dirty colour rectangle and decoration flag that become
//!   [`MapUpdate`]s (vanilla `MapItemSavedData.HoldingPlayer`).
//! * [`MapWorld`] is what the colour scan reads from a level; [`MapData::update_colors`] is
//!   `MapItem.update` and [`MapData::tick_carried_by`] is `tickCarriedBy`.
//! * [`MapData::toggle_banner`], [`MapData::check_banners`], [`MapData::removed_from_frame`]
//!   and [`MapData::add_target_decoration`] are the hooks the banner, frame and explorer code
//!   use.
//! * Locking and scaling (`CartographyTableMenu` and the `map_post_processing` component) are
//!   [`MapData::locked`] and [`MapData::scaled`].
//!
//! Block map colours come from Plank's map colour probe ([`plank_data::map_color`]).

use std::collections::BTreeMap;

use plank_data::map_color::{Brightness, MapColor, map_color};
use plank_data::physics::Fluid;
use plank_items::codec::Codec;
use plank_items::components::nbt::MapDecorations;
use plank_items::components::scalar::DyeColor;
use plank_items::components::text::Text;
use plank_items::registry::{MapDecorationTypes, Ref};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Identifier};

/// The width and height of a map image.
pub const MAP_SIZE: usize = 128;
/// The number of colour bytes of a map image.
pub const MAP_PIXELS: usize = MAP_SIZE * MAP_SIZE;
/// [`MAP_SIZE`] as the `i32` the scan arithmetic uses.
const MAP_SIZE_I32: i32 = 128;
/// The largest scale (`MapItemSavedData.MAX_SCALE`): the image covers 2048 blocks then.
pub const MAX_SCALE: i8 = 4;
/// How many tracked decorations a map holds before it refuses more (`TRACKED_DECORATION_LIMIT`).
pub const TRACKED_DECORATION_LIMIT: i32 = 256;

/// The dimension names vanilla compares (the nether's decoration rotation is time-based).
const NETHER: &str = "minecraft:the_nether";

/// A map id: the `map_id` component and the saved data key `maps/<id>`.
pub type MapId = i32;

/// The key of map `id`'s saved data (`MapId.key`).
pub fn map_key(id: MapId) -> String {
    format!("maps/{id}")
}

// =============================================================================================
// Decorations
// =============================================================================================

/// A map decoration type: an entry of `minecraft:map_decoration_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DecorationType(Ref<MapDecorationTypes>);

impl DecorationType {
    /// The type with registry id `id`.
    pub fn from_id(id: u32) -> Option<Self> {
        Ref::from_id(id).map(Self)
    }

    /// The type named `name` (e.g. `minecraft:banner_white`).
    pub fn from_name(name: &str) -> Option<Self> {
        Ref::from_name(name).map(Self)
    }

    /// `MapDecorationTypes.PLAYER`.
    pub fn player() -> Self {
        Self::from_name("minecraft:player").unwrap_or(Self(
            Ref::from_id(0).unwrap_or_else(|| {
                unreachable!("the map decoration registry always has an entry 0")
            }),
        ))
    }

    /// `MapDecorationTypes.FRAME`.
    pub fn frame() -> Self {
        Self::from_name("minecraft:frame").unwrap_or_else(Self::player)
    }

    /// The type of a banner of `color`.
    pub fn banner(color: DyeColor) -> Self {
        let name = format!("minecraft:banner_{}", color.name());
        Self::from_name(&name).unwrap_or_else(Self::player)
    }

    /// The registry id (the wire value).
    pub fn id(self) -> u32 {
        self.0.id()
    }

    /// The registry name.
    pub fn name(self) -> &'static str {
        self.0.name()
    }

    /// `MapDecorationType.trackCount`: whether decorations of this type count toward the limit.
    pub fn tracks_count(self) -> bool {
        let path = self
            .name()
            .strip_prefix("minecraft:")
            .unwrap_or(self.name());
        matches!(
            path,
            "player"
                | "frame"
                | "red_marker"
                | "blue_marker"
                | "player_off_map"
                | "player_off_limits"
        ) || path.starts_with("banner_")
    }
}

/// One decoration of a map (`MapDecoration`), sent to clients in [updates](MapUpdate).
#[derive(Debug, Clone, PartialEq)]
pub struct Decoration {
    /// The type.
    pub kind: DecorationType,
    /// The x position on the map (-128..=127).
    pub x: i8,
    /// The y position on the map (-128..=127).
    pub y: i8,
    /// The rotation, 0..=15.
    pub rot: i8,
    /// The optional display name.
    pub name: Option<Text>,
}

impl Decoration {
    /// A decoration; the rotation keeps its low four bits.
    pub fn new(kind: DecorationType, x: i8, y: i8, rot: i8, name: Option<Text>) -> Self {
        Self {
            kind,
            x,
            y,
            rot: rot & 15,
            name,
        }
    }
}

// =============================================================================================
// Banner and frame markers
// =============================================================================================

/// A banner marker (`MapBanner`): a banner's position, base colour and custom name.
#[derive(Debug, Clone, PartialEq)]
pub struct Banner {
    /// The banner's block position.
    pub pos: BlockPos,
    /// The banner's base colour.
    pub color: DyeColor,
    /// The banner's custom name.
    pub name: Option<Text>,
}

impl Banner {
    /// `MapBanner.getId`: `banner-<x>,<y>,<z>`.
    pub fn id(&self) -> String {
        format!("banner-{},{},{}", self.pos.x, self.pos.y, self.pos.z)
    }

    /// `MapBanner.getDecoration`: the banner decoration of its colour.
    pub fn decoration(&self) -> DecorationType {
        DecorationType::banner(self.color)
    }

    fn to_nbt(&self) -> Compound {
        let mut out = Compound::new();
        out.insert("pos", int_array(self.pos));
        // Optional in the codec, white when absent.
        if self.color != DyeColor::White {
            out.insert("color", Tag::String(self.color.name().to_owned()));
        }
        if let Some(name) = &self.name
            && let Ok(tag) = name.encode(&plank_items::ops::NbtOps)
        {
            out.insert("name", tag);
        }
        out
    }

    fn from_nbt(tag: &Compound) -> Option<Self> {
        let pos = block_pos(tag.get("pos")?)?;
        let color = tag
            .string("color")
            .and_then(|name| DyeColor::ALL.iter().copied().find(|c| c.name() == name))
            .unwrap_or(DyeColor::White);
        let name = tag
            .get("name")
            .and_then(|tag| Text::decode(&plank_items::ops::NbtOps, tag).ok());
        Some(Self { pos, color, name })
    }
}

/// A frame marker (`MapFrame`): the frame's position, rotation and entity id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// The frame's block position.
    pub pos: BlockPos,
    /// The frame's rotation (degrees, a multiple of 90).
    pub rotation: i32,
    /// The frame entity's id.
    pub entity_id: i32,
}

impl Frame {
    /// `MapFrame.frameId`: `frame-<x>,<y>,<z>`.
    pub fn id(&self) -> String {
        frame_key(self.pos)
    }

    fn to_nbt(self) -> Compound {
        let mut out = Compound::new();
        out.insert("pos", int_array(self.pos));
        out.insert("rotation", Tag::Int(self.rotation));
        out.insert("entity_id", Tag::Int(self.entity_id));
        out
    }

    fn from_nbt(tag: &Compound) -> Option<Self> {
        Some(Self {
            pos: block_pos(tag.get("pos")?)?,
            rotation: tag.int("rotation")?,
            entity_id: tag.int("entity_id")?,
        })
    }
}

/// `MapFrame.frameId(pos)` (and the decoration key of a frame): `frame-<x>,<y>,<z>`.
pub fn frame_key(pos: BlockPos) -> String {
    format!("frame-{},{},{}", pos.x, pos.y, pos.z)
}

/// The decoration key of frame entity `id`: `frame-<id>`.
pub fn frame_entity_key(id: i32) -> String {
    format!("frame-{id}")
}

fn int_array(pos: BlockPos) -> Tag {
    Tag::IntArray(vec![pos.x, pos.y, pos.z])
}

fn block_pos(tag: &Tag) -> Option<BlockPos> {
    let Tag::IntArray(values) = tag else {
        return None;
    };
    let [x, y, z] = values.as_slice() else {
        return None;
    };
    Some(BlockPos::new(*x, *y, *z))
}

// =============================================================================================
// Saved data
// =============================================================================================

/// Errors reading a map saved-data payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapDataError {
    /// A required field is missing or has the wrong type.
    Field(&'static str),
}

impl std::fmt::Display for MapDataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Field(name) => write!(f, "missing or invalid map field '{name}'"),
        }
    }
}

impl std::error::Error for MapDataError {}

type Result<T> = std::result::Result<T, MapDataError>;

/// The saved part of one map (`MapItemSavedData`, without the live decorations and viewers).
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the flags are MapItemSavedData's stored fields"
)]
pub struct MapData {
    /// The centre block x.
    pub center_x: i32,
    /// The centre block z.
    pub center_z: i32,
    /// The dimension the map shows.
    pub dimension: Identifier,
    /// The scale, 0..=4.
    pub scale: i8,
    /// Whether players carrying the map are tracked on it.
    pub tracking_position: bool,
    /// Whether tracked markers stay at the edge instead of disappearing beyond 320 blocks.
    pub unlimited_tracking: bool,
    /// Whether the map is locked (it never updates and cannot be extended).
    pub locked: bool,
    /// The 128x128 colour bytes, row-major (`x + y * 128`).
    pub colors: Vec<u8>,
    /// Banner markers by [`Banner::id`].
    pub banners: BTreeMap<String, Banner>,
    /// Frame markers by [`Frame::id`].
    pub frames: BTreeMap<String, Frame>,
    /// Whether the data changed since it was last saved (runtime only).
    dirty: bool,
}

/// The centre of the span-sized area containing `origin` on one axis: the 64 offset
/// lands before the division and floor, and the centre is the area index times the
/// span, plus half the span, minus 64.
fn area_centre(origin: f64, span: i32) -> i32 {
    #[allow(clippy::cast_possible_truncation)]
    let sector = ((origin + 64.0) / f64::from(span)).floor() as i32;
    sector * span + span / 2 - 64
}

impl MapData {
    /// `MapItemSavedData.createFresh`: a map centred on the area containing (`origin_x`,
    /// `origin_z`), with `scale` and the tracking flags.
    pub fn fresh(
        origin_x: f64,
        origin_z: f64,
        scale: i8,
        tracking_position: bool,
        unlimited_tracking: bool,
        dimension: Identifier,
    ) -> Self {
        // The scale is clamped before it sizes the area, then each axis centres on the
        // area containing its origin.
        let rung = scale.clamp(0, MAX_SCALE);
        let span = MAP_SIZE_I32 * (1 << rung);
        let centre_east = area_centre(origin_x, span);
        let centre_south = area_centre(origin_z, span);
        Self {
            center_x: centre_east,
            center_z: centre_south,
            dimension,
            scale: rung,
            tracking_position,
            unlimited_tracking,
            locked: false,
            colors: vec![0; MAP_PIXELS],
            banners: BTreeMap::new(),
            frames: BTreeMap::new(),
            // Storing new saved data marks it dirty (`SavedDataStorage.set`), so the map is
            // written on the next save even before anything paints it.
            dirty: true,
        }
    }

    /// `MapItemSavedData.locked`: a locked copy: same centre, scale, flags and colours, with
    /// the banner markers (frame markers are not copied, like vanilla).
    #[must_use]
    pub fn locked(&self) -> Self {
        Self {
            locked: true,
            banners: self.banners.clone(),
            dirty: true,
            ..self.clone_without_markers()
        }
    }

    fn clone_without_markers(&self) -> Self {
        Self {
            center_x: self.center_x,
            center_z: self.center_z,
            dimension: self.dimension.clone(),
            scale: self.scale,
            tracking_position: self.tracking_position,
            unlimited_tracking: self.unlimited_tracking,
            locked: self.locked,
            colors: self.colors.clone(),
            banners: BTreeMap::new(),
            frames: BTreeMap::new(),
            dirty: self.dirty,
        }
    }

    /// Restores the decorations of the saved banner and frame markers into `runtime` (the
    /// `MapItemSavedData` constructor adds a decoration for every marker it loads, at the
    /// marker's block position), so they are sent to viewers before any tick recomputes them.
    pub fn seed_runtime(&self, runtime: &mut MapRuntime) {
        for banner in self.banners.values() {
            add_decoration(
                self,
                runtime,
                banner.decoration(),
                None,
                &banner.id(),
                f64::from(banner.pos.x),
                f64::from(banner.pos.z),
                180.0,
                banner.name.clone(),
            );
        }
        for frame in self.frames.values() {
            add_decoration(
                self,
                runtime,
                DecorationType::frame(),
                None,
                &frame_entity_key(frame.entity_id),
                f64::from(frame.pos.x),
                f64::from(frame.pos.z),
                f64::from(frame.rotation),
                None,
            );
        }
    }

    /// `MapItemSavedData.scaled`: a fresh map one scale larger, centred like this one.
    #[must_use]
    pub fn scaled(&self) -> Self {
        Self::fresh(
            f64::from(self.center_x),
            f64::from(self.center_z),
            (self.scale + 1).clamp(0, MAX_SCALE),
            self.tracking_position,
            self.unlimited_tracking,
            self.dimension.clone(),
        )
    }

    /// Whether the data changed since [`MapData::mark_saved`].
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Clears the dirty flag after a save.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// Marks the data dirty (the app can force a save of a new file).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// The colour byte at (`x`, `y`), `None` outside the image.
    pub fn color(&self, x: i32, y: i32) -> Option<u8> {
        if !(0..MAP_SIZE_I32).contains(&x) || !(0..MAP_SIZE_I32).contains(&y) {
            return None;
        }
        let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
        self.colors.get(x + y * MAP_SIZE).copied()
    }

    /// `MapItemSavedData.updateColor`: sets (`x`, `y`) and reports whether it changed.
    pub fn update_color(&mut self, runtime: &mut MapRuntime, x: i32, y: i32, color: u8) -> bool {
        let (Ok(px), Ok(py)) = (usize::try_from(x), usize::try_from(y)) else {
            return false;
        };
        let index = px + py * MAP_SIZE;
        if self.colors.get(index).copied() == Some(color) {
            return false;
        }
        self.set_color(runtime, x, y, color);
        true
    }

    /// `MapItemSavedData.setColor`: writes the colour, then marks the data and every viewer's
    /// patch dirty.
    pub fn set_color(&mut self, runtime: &mut MapRuntime, x: i32, y: i32, color: u8) {
        let (Ok(px), Ok(py)) = (usize::try_from(x), usize::try_from(y)) else {
            return;
        };
        let index = px + py * MAP_SIZE;
        if let Some(slot) = self.colors.get_mut(index) {
            *slot = color;
        }
        self.dirty = true;
        runtime.mark_colors_dirty(x, y);
    }

    /// `MapItemSavedData.toggleBanner`: adds or removes the banner at `pos`. Returns whether
    /// the map is in range and the toggle happened.
    pub fn toggle_banner(
        &mut self,
        runtime: &mut MapRuntime,
        world: &dyn MapWorld,
        pos: BlockPos,
    ) -> bool {
        // The in-range test runs before the banner is looked up at all; a removal then
        // takes precedence over the tracked-marker limit, and either successful change
        // marks the data dirty.
        let blocks_per_pixel = 1 << self.scale;
        let centre_east = f64::from(pos.x) + 0.5;
        let centre_south = f64::from(pos.z) + 0.5;
        let pixel_offset_east =
            (centre_east - f64::from(self.center_x)) / f64::from(blocks_per_pixel);
        let pixel_offset_south =
            (centre_south - f64::from(self.center_z)) / f64::from(blocks_per_pixel);
        if !(-63.0..=63.0).contains(&pixel_offset_east)
            || !(-63.0..=63.0).contains(&pixel_offset_south)
        {
            return false;
        }
        let Some(found) = world.banner(pos) else {
            return false;
        };
        let marker_key = found.id();
        if self.banners.get(&marker_key) == Some(&found) {
            self.banners.remove(&marker_key);
            runtime.remove_decoration(&marker_key);
            self.dirty = true;
            return true;
        }
        if runtime.is_tracked_count_over_limit(TRACKED_DECORATION_LIMIT) {
            return false;
        }
        self.banners.insert(marker_key.clone(), found.clone());
        add_decoration(
            self,
            runtime,
            found.decoration(),
            Some(world),
            &marker_key,
            centre_east,
            centre_south,
            180.0,
            found.name.clone(),
        );
        self.dirty = true;
        true
    }

    /// `MapItemSavedData.checkBanners`: drops the banner markers whose banner is gone or
    /// changed at (`x`, `z`).
    pub fn check_banners(
        &mut self,
        runtime: &mut MapRuntime,
        world: &dyn MapWorld,
        x: i32,
        z: i32,
    ) {
        let stale: Vec<String> = self
            .banners
            .iter()
            .filter(|(_, expected)| expected.pos.x == x && expected.pos.z == z)
            .filter(|(_, expected)| world.banner(expected.pos).as_ref() != Some(*expected))
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            self.banners.remove(&id);
            runtime.remove_decoration(&id);
            self.dirty = true;
        }
    }

    /// `MapItemSavedData.removedFromFrame`: drops the frame's decoration and marker.
    pub fn removed_from_frame(&mut self, runtime: &mut MapRuntime, pos: BlockPos, entity_id: i32) {
        runtime.remove_decoration(&frame_entity_key(entity_id));
        self.frames.remove(&frame_key(pos));
        self.dirty = true;
    }

    /// `MapItemSavedData.addTargetDecoration`: adds an explorer target to a map item's
    /// `map_decorations` component (used when an explorer map is created).
    pub fn add_target_decoration(
        stack: &mut plank_items::ItemStack,
        position: BlockPos,
        key: &str,
        decoration_type: DecorationType,
    ) {
        let mut decorations = match stack.get(plank_items::ComponentType::MAP_DECORATIONS) {
            Some(plank_items::ComponentValue::MapDecorations(decorations)) => {
                (**decorations).clone()
            }
            _ => MapDecorations::default(),
        };
        let Some(kind) = Ref::from_id(decoration_type.id()) else {
            return;
        };
        decorations.decorations.insert(
            key.to_owned(),
            plank_items::components::nbt::MapDecoration {
                kind,
                x: f64::from(position.x),
                z: f64::from(position.z),
                rotation: 180.0,
            },
        );
        stack.set(
            plank_items::ComponentType::MAP_DECORATIONS,
            plank_items::ComponentValue::MapDecorations(std::sync::Arc::new(decorations)),
        );
    }

    /// The saved-data payload (`MapItemSavedData.CODEC`'s fields, inside the document's
    /// `data` compound).
    #[allow(
        clippy::cast_possible_wrap,
        reason = "the colour bytes are reinterpreted as NBT bytes"
    )]
    pub fn to_nbt(&self) -> Compound {
        // The codec's optional fields are left out at their defaults, as vanilla writes them.
        let mut out = Compound::new();
        out.insert("dimension", Tag::String(self.dimension.to_string()));
        out.insert("xCenter", Tag::Int(self.center_x));
        out.insert("zCenter", Tag::Int(self.center_z));
        if self.scale != 0 {
            out.insert("scale", Tag::Byte(self.scale));
        }
        out.insert(
            "colors",
            Tag::ByteArray(self.colors.iter().map(|c| *c as i8).collect()),
        );
        if !self.tracking_position {
            out.insert("trackingPosition", Tag::Byte(0));
        }
        if self.unlimited_tracking {
            out.insert("unlimitedTracking", Tag::Byte(1));
        }
        if self.locked {
            out.insert("locked", Tag::Byte(1));
        }
        if !self.banners.is_empty() {
            out.insert(
                "banners",
                Tag::List(
                    self.banners
                        .values()
                        .map(|b| Tag::Compound(b.to_nbt()))
                        .collect(),
                ),
            );
        }
        if !self.frames.is_empty() {
            out.insert(
                "frames",
                Tag::List(
                    self.frames
                        .values()
                        .map(|f| Tag::Compound(f.to_nbt()))
                        .collect(),
                ),
            );
        }
        out
    }

    /// Reads a saved-data payload. Optional fields take vanilla's defaults (`scale` 0 clamped
    /// to 4, tracking on, unlimited and locked off, no markers); colours of the wrong length
    /// are all zero, as vanilla keeps its default buffer.
    #[allow(
        clippy::cast_sign_loss,
        reason = "the NBT bytes are reinterpreted as colour bytes"
    )]
    pub fn from_nbt(tag: &Compound) -> Result<Self> {
        let dimension = tag
            .string("dimension")
            .ok_or(MapDataError::Field("dimension"))
            .and_then(|name| {
                Identifier::parse(name).map_err(|_| MapDataError::Field("dimension"))
            })?;
        let center_x = tag.int("xCenter").ok_or(MapDataError::Field("xCenter"))?;
        let center_z = tag.int("zCenter").ok_or(MapDataError::Field("zCenter"))?;
        let scale = tag.byte("scale").unwrap_or(0).clamp(0, MAX_SCALE);
        let colors = match tag.get("colors") {
            Some(Tag::ByteArray(bytes)) if bytes.len() == MAP_PIXELS => {
                bytes.iter().map(|b| *b as u8).collect()
            }
            _ => vec![0; MAP_PIXELS],
        };
        let flag = |key: &str, default: bool| tag.boolean(key).unwrap_or(default);
        let mut banners = BTreeMap::new();
        for entry in tag.list("banners").unwrap_or_default() {
            if let Tag::Compound(entry) = entry
                && let Some(banner) = Banner::from_nbt(entry)
            {
                banners.insert(banner.id(), banner);
            }
        }
        let mut frames = BTreeMap::new();
        for entry in tag.list("frames").unwrap_or_default() {
            if let Tag::Compound(entry) = entry
                && let Some(frame) = Frame::from_nbt(entry)
            {
                frames.insert(frame.id(), frame);
            }
        }
        Ok(Self {
            center_x,
            center_z,
            dimension,
            scale,
            tracking_position: flag("trackingPosition", true),
            unlimited_tracking: flag("unlimitedTracking", false),
            locked: flag("locked", false),
            colors,
            banners,
            frames,
            dirty: false,
        })
    }
}

/// The map id counter (`MapIndex`): `data/maps/last_id.dat`, `{map: <last id>}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapIndex {
    last_map_id: i32,
}

impl Default for MapIndex {
    fn default() -> Self {
        // `MapIndex()` starts at NO_MAP_ID (-1).
        Self { last_map_id: -1 }
    }
}

impl MapIndex {
    /// A counter with no map created yet (`MapIndex()`, `-1`).
    pub fn new() -> Self {
        Self::default()
    }

    /// A counter whose last id is `last` (`MapIndex(int)`).
    pub fn with_last(last: i32) -> Self {
        Self { last_map_id: last }
    }

    /// The last id handed out.
    pub fn last(&self) -> i32 {
        self.last_map_id
    }

    /// `MapIndex.getNextMapId`: the next id (wrapping like Java's `int`).
    pub fn next_id(&mut self) -> MapId {
        self.last_map_id = self.last_map_id.wrapping_add(1);
        self.last_map_id
    }

    /// The saved-data payload (`{map: <last id>}`; vanilla omits it when it is -1).
    pub fn to_nbt(&self) -> Compound {
        let mut out = Compound::new();
        if self.last_map_id != -1 {
            out.insert("map", Tag::Int(self.last_map_id));
        }
        out
    }

    /// Reads the payload (`{map}`, default -1).
    pub fn from_nbt(tag: &Compound) -> Self {
        Self::with_last(tag.int("map").unwrap_or(-1))
    }
}

// =============================================================================================
// Runtime: decorations and per-viewer patches
// =============================================================================================

/// One player holding the map (`MapItemSavedData.HoldingPlayer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer {
    /// The player's id.
    pub id: u64,
    /// The player's plain-text name as last seen holding the map: the decoration key of
    /// their marker, needed to remove it once they are gone from the lookup.
    name: Option<String>,
    dirty_data: bool,
    min_x: i32,
    min_y: i32,
    max_x: i32,
    max_y: i32,
    dirty_decorations: bool,
    tick: i32,
    /// The scan step (`MapItem.update` skips columns this many off a grid).
    pub step: i32,
}

impl Viewer {
    fn new(id: u64) -> Self {
        Self {
            id,
            name: None,
            dirty_data: true,
            min_x: 0,
            min_y: 0,
            max_x: MAP_SIZE_I32 - 1,
            max_y: MAP_SIZE_I32 - 1,
            dirty_decorations: true,
            tick: 0,
            step: 0,
        }
    }

    fn mark_colors_dirty(&mut self, column: i32, row: i32) {
        // A clean rectangle starts at the point, then every point grows it to include
        // itself; the four bounds are independent, so their order cannot be seen.
        if !self.dirty_data {
            self.dirty_data = true;
            self.min_x = column;
            self.min_y = row;
            self.max_x = column;
            self.max_y = row;
        }
        if column < self.min_x {
            self.min_x = column;
        }
        if row < self.min_y {
            self.min_y = row;
        }
        if column > self.max_x {
            self.max_x = column;
        }
        if row > self.max_y {
            self.max_y = row;
        }
    }

    /// Advances the decoration tick when decorations are pending and reports whether this attempt is due.
    fn take_decoration_turn(&mut self) -> bool {
        if !self.dirty_decorations {
            return false;
        }
        let attempt = self.tick;
        self.tick = self.tick.wrapping_add(1);
        if attempt % 5 == 0 {
            self.dirty_decorations = false;
            true
        } else {
            false
        }
    }
}

/// The live state of one map: its decorations, tracked count and viewers. Never saved.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MapRuntime {
    decorations: Vec<(String, Decoration)>,
    tracked_count: i32,
    viewers: Vec<Viewer>,
}

impl MapRuntime {
    /// An empty runtime.
    pub fn new() -> Self {
        Self::default()
    }

    /// The runtime a locked copy starts with (`MapItemSavedData.locked` copies the
    /// decorations and the tracked count; the viewers of a fresh saved-data object start
    /// empty, so none carry over).
    #[must_use]
    pub fn copied_decorations(&self) -> Self {
        Self {
            decorations: self.decorations.clone(),
            tracked_count: self.tracked_count,
            viewers: Vec::new(),
        }
    }

    /// The decorations, in insertion order.
    pub fn decorations(&self) -> impl Iterator<Item = (&str, &Decoration)> {
        self.decorations.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// The decoration named `key`.
    pub fn decoration(&self, key: &str) -> Option<&Decoration> {
        self.decorations
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// How many tracked decorations the map has.
    pub fn tracked_count(&self) -> i32 {
        self.tracked_count
    }

    /// `isTrackedCountOverLimit`.
    pub fn is_tracked_count_over_limit(&self, limit: i32) -> bool {
        self.tracked_count > limit
    }

    /// The viewers, in the order they first held the map.
    pub fn viewers(&self) -> &[Viewer] {
        &self.viewers
    }

    /// The viewer with `id`, added (marked fully dirty) when missing.
    pub fn viewer(&mut self, id: u64) -> &mut Viewer {
        if let Some(index) = self.viewers.iter().position(|v| v.id == id) {
            return &mut self.viewers[index];
        }
        self.viewers.push(Viewer::new(id));
        let index = self.viewers.len() - 1;
        &mut self.viewers[index]
    }

    /// The viewer with `id`, if it holds the map.
    pub fn viewer_mut(&mut self, id: u64) -> Option<&mut Viewer> {
        self.viewers.iter_mut().find(|v| v.id == id)
    }

    /// Removes viewer `id` (`carriedByPlayers.remove` and `carriedBy.remove`).
    pub fn remove_viewer(&mut self, id: u64) -> bool {
        let before = self.viewers.len();
        self.viewers.retain(|v| v.id != id);
        self.viewers.len() != before
    }

    /// Removes the decoration named `key`, adjusting the tracked count
    /// (`MapItemSavedData.removeDecoration`).
    pub fn remove_decoration(&mut self, key: &str) {
        if let Some(index) = self.decorations.iter().position(|(k, _)| k == key) {
            let (_, removed) = self.decorations.remove(index);
            if removed.kind.tracks_count() {
                self.tracked_count -= 1;
            }
        }
        // Vanilla marks the decorations dirty even when there was nothing to remove.
        self.mark_decorations_dirty();
    }

    fn mark_colors_dirty(&mut self, x: i32, y: i32) {
        for viewer in &mut self.viewers {
            viewer.mark_colors_dirty(x, y);
        }
    }

    /// `setDecorationsDirty`: every viewer sends the decorations in its next packet.
    pub fn mark_decorations_dirty(&mut self) {
        for viewer in &mut self.viewers {
            viewer.dirty_decorations = true;
        }
    }

    /// The patch of the dirty rectangle, then resets it (`createPatch`).
    fn take_patch(&mut self, data: &MapData, id: u64) -> Option<MapPatch> {
        let viewer = self.viewers.iter_mut().find(|v| v.id == id)?;
        if !viewer.dirty_data {
            return None;
        }
        viewer.dirty_data = false;
        let (start_x, start_y) = (viewer.min_x, viewer.min_y);
        let width = viewer.max_x - viewer.min_x + 1;
        let height = viewer.max_y - viewer.min_y + 1;
        let mut colors = vec![0u8; usize::try_from(width * height).unwrap_or(0)];
        for x in 0..width {
            for y in 0..height {
                let sx = start_x + x;
                let sy = start_y + y;
                colors[usize::try_from(x + y * width).unwrap_or(0)] =
                    data.color(sx, sy).unwrap_or(0);
            }
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(MapPatch {
            start_x: start_x as u8,
            start_y: start_y as u8,
            width: width as u8,
            height: height as u8,
            colors,
        })
    }

    /// `HoldingPlayer.nextUpdatePacket`: the viewer's next update, if any (a colour patch
    /// when its rectangle is dirty, decorations at most every five packet attempts).
    pub fn next_update(&mut self, data: &MapData, id: MapId, viewer_id: u64) -> Option<MapUpdate> {
        // The viewer's tick advances only while its decorations are pending, and the
        // markers go out only on a due attempt; the colour patch is taken either way.
        let decorations_due = {
            let holder = self.viewers.iter_mut().find(|v| v.id == viewer_id)?;
            holder.take_decoration_turn()
        };
        let markers = if decorations_due {
            Some(
                self.decorations
                    .iter()
                    .map(|(_, decoration)| decoration.clone())
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        let colour_patch = self.take_patch(data, viewer_id);
        if markers.is_none() && colour_patch.is_none() {
            return None;
        }
        Some(MapUpdate {
            id,
            scale: data.scale,
            locked: data.locked,
            decorations: markers,
            patch: colour_patch,
        })
    }
}

/// One colour patch of a map update (`MapItemSavedData.MapPatch`). The wire form writes
/// `width, height, startX, startY` and then the colours; width 0 means no patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapPatch {
    /// Left column.
    pub start_x: u8,
    /// Top row.
    pub start_y: u8,
    /// Columns.
    pub width: u8,
    /// Rows.
    pub height: u8,
    /// `width * height` colour bytes, row-major.
    pub colors: Vec<u8>,
}

/// A map update packet's content (`ClientboundMapItemDataPacket`).
#[derive(Debug, Clone, PartialEq)]
pub struct MapUpdate {
    /// The map id.
    pub id: MapId,
    /// The map's scale.
    pub scale: i8,
    /// Whether the map is locked.
    pub locked: bool,
    /// The decorations to replace the client's, when sent.
    pub decorations: Option<Vec<Decoration>>,
    /// The colour patch, when sent.
    pub patch: Option<MapPatch>,
}

// =============================================================================================
// The world the map reads
// =============================================================================================

/// What a map reads from a level (`Level`/`LevelChunk`).
pub trait MapWorld {
    /// `dimensionType().hasCeiling()` (the nether, the end).
    fn has_ceiling(&self) -> bool;
    /// The lowest buildable y.
    fn min_y(&self) -> i32;
    /// The game time in ticks (the nether's decoration rotation).
    fn game_time(&self) -> i64;
    /// Whether the chunk at (`chunk_x`, `chunk_z`) is loaded, and if so whether it is empty;
    /// `None` when it is not loaded (vanilla would load it; Plank skips the pixel).
    fn chunk(&self, chunk_x: i32, chunk_z: i32) -> Option<bool>;
    /// `chunk.getHeight(WORLD_SURFACE, x, z)`: the y of the highest non-air block.
    fn world_surface(&self, x: i32, z: i32) -> i32;
    /// The block state id at (`x`, `y`, `z`).
    fn block_state(&self, x: i32, y: i32, z: i32) -> u16;
    /// The banner at `pos`, if there is one there.
    fn banner(&self, pos: BlockPos) -> Option<Banner>;
}

/// The facts about one player that map tracking reads (`ServerPlayer` state).
#[derive(Debug, Clone, PartialEq)]
pub struct HolderFacts {
    /// The player's plain text name.
    pub name: String,
    /// The player's dimension.
    pub dimension: Identifier,
    /// Block x.
    pub x: f64,
    /// Block y.
    pub y: f64,
    /// Block z.
    pub z: f64,
    /// The player's yaw.
    pub yaw: f32,
    /// Whether the player entity is removed.
    pub removed: bool,
    /// The map ids in the player's inventory (`Inventory.contains(mapMatcher)`).
    pub carried_maps: Vec<MapId>,
    /// Whether the player wears a map-invisibility item (not in either hand).
    pub invisible_equipment: bool,
}

/// A lookup of the players a map is carried by.
pub trait HolderLookup {
    /// The facts about player `id`, if they are still online.
    fn holder(&self, id: u64) -> Option<HolderFacts>;
}

impl<S: std::hash::BuildHasher> HolderLookup for std::collections::HashMap<u64, HolderFacts, S> {
    fn holder(&self, id: u64) -> Option<HolderFacts> {
        self.get(&id).cloned()
    }
}

/// An item frame holding a map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameFacts {
    /// The frame's block position.
    pub pos: BlockPos,
    /// The frame's rotation (degrees).
    pub rotation: i32,
    /// The frame entity's id.
    pub entity_id: i32,
}

// =============================================================================================
// Colour updates
// =============================================================================================

impl MapData {
    /// `MapItem.update`: scans the area around the player holding the map and updates the
    /// colour of each pixel that changed. `player_x`/`player_z` are the player's position,
    /// `viewer` the holding player's id (its scan step advances).
    #[allow(clippy::too_many_lines, reason = "one pass of the vanilla scan")]
    pub fn update_colors(
        &mut self,
        runtime: &mut MapRuntime,
        viewer: u64,
        player_x: f64,
        player_z: f64,
        world: &dyn MapWorld,
    ) {
        let scale = 1i32 << self.scale;
        let center_x = self.center_x;
        let center_z = self.center_z;
        #[allow(clippy::cast_possible_truncation)]
        let player_img_x = ((player_x - f64::from(center_x)).floor() as i32) / scale + 64;
        #[allow(clippy::cast_possible_truncation)]
        let player_img_y = ((player_z - f64::from(center_z)).floor() as i32) / scale + 64;
        let mut radius = MAP_SIZE_I32 / scale;
        if world.has_ceiling() {
            radius /= 2;
        }
        let step = {
            let v = runtime.viewer(viewer);
            v.step = v.step.wrapping_add(1);
            v.step
        };
        let min_y = world.min_y();
        let mut found_consecutive_changes = false;
        for img_x in (player_img_x - radius + 1)..(player_img_x + radius) {
            if (img_x & 15) == (step & 15) || found_consecutive_changes {
                found_consecutive_changes = false;
                let mut previous_average_area_height = 0.0f64;
                for img_y in (player_img_y - radius - 1)..(player_img_y + radius) {
                    if !(0..MAP_SIZE_I32).contains(&img_x) || !(-1..MAP_SIZE_I32).contains(&img_y) {
                        continue;
                    }
                    let distance_to_player_sqr =
                        (img_x - player_img_x).pow(2) + (img_y - player_img_y).pow(2);
                    let dither_black = distance_to_player_sqr > (radius - 2) * (radius - 2);
                    let averaging_area_min_x = (center_x / scale + img_x - 64) * scale;
                    let averaging_area_min_z = (center_z / scale + img_y - 64) * scale;
                    let chunk_x = averaging_area_min_x >> 4;
                    let chunk_z = averaging_area_min_z >> 4;
                    let Some(empty) = world.chunk(chunk_x, chunk_z) else {
                        continue;
                    };
                    if empty {
                        continue;
                    }
                    let mut water_depth = 0i32;
                    let mut average_area_height = 0.0f64;
                    let mut counts: Vec<(MapColor, u32)> = Vec::new();
                    let add = |color: MapColor, count: u32, counts: &mut Vec<(MapColor, u32)>| {
                        if let Some((_, n)) = counts.iter_mut().find(|(c, _)| *c == color) {
                            *n += count;
                        } else {
                            counts.push((color, count));
                        }
                    };
                    if world.has_ceiling() {
                        let mut ceiling_noise = averaging_area_min_x
                            .wrapping_add(averaging_area_min_z.wrapping_mul(231_871));
                        ceiling_noise = ceiling_noise
                            .wrapping_mul(ceiling_noise)
                            .wrapping_mul(31_287_121)
                            .wrapping_add(ceiling_noise.wrapping_mul(11));
                        if (ceiling_noise >> 20) & 1 == 0 {
                            add(MapColor::from_id(10), 10, &mut counts);
                        } else {
                            add(MapColor::from_id(11), 100, &mut counts);
                        }
                        average_area_height = 100.0;
                    } else {
                        for delta_x in 0..scale {
                            for delta_z in 0..scale {
                                let x = averaging_area_min_x + delta_x;
                                let z = averaging_area_min_z + delta_z;
                                let mut column_y = world.world_surface(x, z) + 1;
                                let state = if column_y <= min_y {
                                    bedrock_state()
                                } else {
                                    let mut state;
                                    loop {
                                        column_y -= 1;
                                        state = world.block_state(x, column_y, z);
                                        if !map_color(state).is_none() || column_y <= min_y {
                                            break;
                                        }
                                    }
                                    if column_y > min_y && !fluid_of(state).is_empty() {
                                        let mut solid_y = column_y - 1;
                                        loop {
                                            let below = world.block_state(x, solid_y, z);
                                            solid_y -= 1;
                                            water_depth += 1;
                                            if solid_y <= min_y || fluid_of(below).is_empty() {
                                                break;
                                            }
                                        }
                                        correct_state_for_fluid(state)
                                    } else {
                                        state
                                    }
                                };
                                self.check_banners(runtime, world, x, z);
                                average_area_height +=
                                    f64::from(column_y) / f64::from(scale * scale);
                                add(map_color(state), 1, &mut counts);
                            }
                        }
                    }
                    water_depth /= scale * scale;
                    let color = highest_count(&counts);
                    let brightness = if color == MapColor::WATER {
                        let diff =
                            f64::from(water_depth) * 0.1 + f64::from((img_x + img_y) & 1) * 0.2;
                        if diff < 0.5 {
                            Brightness::High
                        } else if diff > 0.9 {
                            Brightness::Low
                        } else {
                            Brightness::Normal
                        }
                    } else {
                        let diff = (average_area_height - previous_average_area_height) * 4.0
                            / f64::from(scale + 4)
                            + (f64::from((img_x + img_y) & 1) - 0.5) * 0.4;
                        if diff > 0.6 {
                            Brightness::High
                        } else if diff < -0.6 {
                            Brightness::Low
                        } else {
                            Brightness::Normal
                        }
                    };
                    previous_average_area_height = average_area_height;
                    if img_y >= 0
                        && distance_to_player_sqr < radius * radius
                        && (!dither_black || (img_x + img_y) & 1 != 0)
                    {
                        found_consecutive_changes |=
                            self.update_color(runtime, img_x, img_y, color.packed(brightness));
                    }
                }
            }
        }
    }

    /// `MapItemSavedData.tickCarriedBy`: tracks the players carrying the map, the frame it is
    /// in, and the static decorations of the item's `map_decorations` component.
    #[allow(clippy::too_many_arguments)]
    pub fn tick_carried_by(
        &mut self,
        runtime: &mut MapRuntime,
        map_id: MapId,
        ticking: u64,
        static_decorations: Option<&MapDecorations>,
        frame: Option<FrameFacts>,
        holders: &dyn HolderLookup,
        world: &dyn MapWorld,
    ) {
        runtime.viewer(ticking);
        if let Some(holder) = holders.holder(ticking)
            && !holder.carried_maps.contains(&map_id)
        {
            runtime.remove_decoration(&holder.name);
        }
        let mut i = 0;
        while i < runtime.viewers.len() {
            let id = runtime.viewers[i].id;
            let Some(other) = holders.holder(id) else {
                // The holder is gone (disconnected): their marker goes with their viewer
                // record, like vanilla's removed-player branch.
                let name = runtime.viewers[i].name.take();
                runtime.remove_viewer(id);
                if let Some(name) = name {
                    runtime.remove_decoration(&name);
                }
                continue;
            };
            runtime.viewers[i].name = Some(other.name.clone());
            if !other.removed && (frame.is_some() || other.carried_maps.contains(&map_id)) {
                if frame.is_none() && other.dimension == self.dimension && self.tracking_position {
                    add_decoration(
                        self,
                        runtime,
                        DecorationType::player(),
                        Some(world),
                        &other.name,
                        other.x,
                        other.z,
                        f64::from(other.yaw),
                        None,
                    );
                }
            } else {
                runtime.remove_viewer(id);
                runtime.remove_decoration(&other.name);
            }
            if id != ticking && other.invisible_equipment {
                runtime.remove_decoration(&other.name);
            }
            i += 1;
        }
        if let Some(frame) = frame
            && self.tracking_position
        {
            let existing = self.frames.get(&frame_key(frame.pos)).copied();
            if let Some(existing) = existing
                && frame.entity_id != existing.entity_id
            {
                runtime.remove_decoration(&frame_entity_key(existing.entity_id));
            }
            let marker = Frame {
                pos: frame.pos,
                rotation: frame.rotation,
                entity_id: frame.entity_id,
            };
            add_decoration(
                self,
                runtime,
                DecorationType::frame(),
                Some(world),
                &frame_entity_key(frame.entity_id),
                f64::from(frame.pos.x),
                f64::from(frame.pos.z),
                f64::from(frame.rotation),
                None,
            );
            if self.frames.insert(marker.id(), marker) != Some(marker) {
                self.dirty = true;
            }
        }
        if let Some(static_decorations) = static_decorations {
            for (key, entry) in &static_decorations.decorations {
                if runtime.decoration(key).is_none()
                    && let Some(kind) = DecorationType::from_id(entry.kind.id())
                {
                    add_decoration(
                        self,
                        runtime,
                        kind,
                        Some(world),
                        key,
                        entry.x,
                        entry.z,
                        f64::from(entry.rotation),
                        None,
                    );
                }
            }
        }
    }
}

/// The colour with the highest count; ties keep the first inserted
/// (`Multisets.copyHighestCountFirst` over a `LinkedHashMultiset`).
fn highest_count(counts: &[(MapColor, u32)]) -> MapColor {
    let mut best = MapColor::NONE;
    let mut best_count = 0;
    for (color, count) in counts {
        if *count > best_count {
            best = *color;
            best_count = *count;
        }
    }
    best
}

/// The state of bedrock (`Blocks.BEDROCK`), for columns below the world.
fn bedrock_state() -> u16 {
    plank_data::blocks::default_state("minecraft:bedrock").unwrap_or(0)
}

/// The fluid of a state, from the physics table.
fn fluid_of(state: u16) -> Fluid {
    plank_data::physics::state(state).map_or(Fluid::Empty, |s| s.fluid)
}

/// `getCorrectStateForFluidBlock`: the fluid's legacy block when it does not hold its own
/// face up (water becomes the water block, whose colour is `WATER`; lava the lava block).
fn correct_state_for_fluid(state: u16) -> u16 {
    // `isFaceSturdy(level, pos, Direction.UP)`: face 1 (DOWN 0, UP 1), any support type.
    let up_mask = 0b111 << 3;
    let sturdy_up = plank_data::physics::state(state).is_some_and(|s| s.sturdy & up_mask != 0);
    if fluid_of(state).is_empty() || sturdy_up {
        return state;
    }
    let name = match fluid_of(state) {
        Fluid::Water | Fluid::FlowingWater => "minecraft:water",
        Fluid::Lava | Fluid::FlowingLava => "minecraft:lava",
        Fluid::Empty => return state,
    };
    plank_data::blocks::default_state(name).unwrap_or(state)
}

// =============================================================================================
// Decorations
// =============================================================================================

/// `MapItemSavedData.addDecoration`: computes the decoration's map position and rotation and
/// inserts it, marking the decorations dirty when it changed.
#[allow(clippy::too_many_arguments)]
fn add_decoration(
    data: &MapData,
    runtime: &mut MapRuntime,
    kind: DecorationType,
    world: Option<&dyn MapWorld>,
    key: &str,
    x: f64,
    z: f64,
    y_rot: f64,
    name: Option<Text>,
) {
    let scale = 1 << data.scale;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the scale is at most 16; Java divides in float"
    )]
    let dx = ((x - f64::from(data.center_x)) as f32) / scale as f32;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the scale is at most 16; Java divides in float"
    )]
    let dz = ((z - f64::from(data.center_z)) as f32) / scale as f32;
    let Some((kind, mx, my, rot)) = decoration_location(data, kind, world, y_rot, dx, dz) else {
        runtime.remove_decoration(key);
        return;
    };
    let decoration = Decoration::new(kind, mx, my, rot, name);
    let previous = runtime
        .decorations
        .iter()
        .position(|(k, _)| k == key)
        .map(|index| runtime.decorations[index].1.clone());
    if previous.as_ref() == Some(&decoration) {
        return;
    }
    if let Some(index) = runtime.decorations.iter().position(|(k, _)| k == key) {
        runtime.decorations[index].1 = decoration.clone();
    } else {
        runtime
            .decorations
            .push((key.to_owned(), decoration.clone()));
    }
    if let Some(previous) = previous
        && previous.kind.tracks_count()
    {
        runtime.tracked_count -= 1;
    }
    if kind.tracks_count() {
        runtime.tracked_count += 1;
    }
    runtime.mark_decorations_dirty();
}

/// `calculateDecorationLocationAndType`: the type, clamped position and rotation, or `None`
/// when a non-player decoration is off the map and tracking is limited.
fn decoration_location(
    data: &MapData,
    kind: DecorationType,
    world: Option<&dyn MapWorld>,
    y_rot: f64,
    dx: f32,
    dz: f32,
) -> Option<(DecorationType, i8, i8, i8)> {
    let mx = clamp_map_coordinate(dx);
    let my = clamp_map_coordinate(dz);
    let player = DecorationType::player();
    if kind == player {
        if is_inside_map(dx, dz) {
            return Some((kind, mx, my, calculate_rotation(data, world, y_rot)));
        }
        let outside = if dx.abs() < 320.0 && dz.abs() < 320.0 {
            DecorationType::from_name("minecraft:player_off_map")?
        } else if data.unlimited_tracking {
            DecorationType::from_name("minecraft:player_off_limits")?
        } else {
            return None;
        };
        return Some((outside, mx, my, calculate_rotation(data, world, y_rot)));
    }
    if !is_inside_map(dx, dz) && !data.unlimited_tracking {
        return None;
    }
    Some((kind, mx, my, calculate_rotation(data, world, y_rot)))
}

/// `isInsideMap`: within the 63-block half image (before clamping).
fn is_inside_map(dx: f32, dz: f32) -> bool {
    (-63.0..=63.0).contains(&dx) && (-63.0..=63.0).contains(&dz)
}

/// `clampMapCoordinate`.
fn clamp_map_coordinate(delta: f32) -> i8 {
    if delta <= -63.0 {
        -128
    } else if delta >= 63.0 {
        127
    } else {
        #[allow(clippy::cast_possible_truncation)]
        let value = (delta * 2.0 + 0.5) as i32;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Java's (byte) cast, in range here"
        )]
        let value = value as i8;
        value
    }
}

/// `calculateRotation`: in the nether a time-based pseudo-random angle, elsewhere the yaw
/// rounded to 16 steps.
fn calculate_rotation(data: &MapData, world: Option<&dyn MapWorld>, y_rot: f64) -> i8 {
    // The yaw angle: pushed eight degrees away from zero on its own sign side, scaled
    // by 16/360 in that order and truncated through an int to a byte. Computing it
    // reads nothing, so the nether override below can replace it afterwards.
    let shifted_yaw = if y_rot < 0.0 {
        y_rot - 8.0
    } else {
        y_rot + 8.0
    };
    #[allow(clippy::cast_possible_truncation)]
    let sixteenths = (shifted_yaw * 16.0 / 360.0) as i32;
    #[allow(clippy::cast_possible_truncation, reason = "Java's (byte) cast")]
    let yaw_angle = sixteenths as i8;
    if data.dimension.as_str() != NETHER {
        return yaw_angle;
    }
    // The nether angle overrides it: the game time divided by ten in integer division
    // first, then the wrapping polynomial (each multiplication and the addition wrap
    // on their own), shifted and masked to four bits before the byte cast.
    let Some(world) = world else {
        return yaw_angle;
    };
    #[allow(clippy::cast_possible_truncation)]
    let tenths = (world.game_time() / 10) as i32;
    let spin = tenths
        .wrapping_mul(tenths)
        .wrapping_mul(34_187_121)
        .wrapping_add(tenths.wrapping_mul(121));
    #[allow(clippy::cast_possible_truncation, reason = "masked to four bits")]
    let step_angle = ((spin >> 15) & 15) as i8;
    step_angle
}

#[cfg(test)]
mod tests;
