//! Entity types and synched data layouts from Plank's data probe (ADR 0013, M10 D12 and D44).
//!
//! Per entity type ([`EntityType`], indexed by `minecraft:entity_type` registry id): its
//! dimensions and eye height, mob category, vanilla's tracking range (in chunks) and update
//! interval, `trackDeltas`, fire immunity, whether it is saved and summonable, Spigot's
//! tracking-range class and Paper's activation type (both derived from the entity class, as
//! Paper does per entity), and, for living types, the default attribute supplier (which
//! attribute instances the type has and their base values).
//!
//! Per entity class that declares synched data ([`DataClass`], parents first): its accessors in
//! index order with their serializer and the value they are defined with ([`SynchedField`]). A
//! type's full layout is its data class's chain from [`Entity`](DataClass) down
//! ([`synched_layout`]); the few types whose defaults differ from their class's (air supply of
//! dolphins and axolotls, minecart display offsets, a thrown item's stack) carry overrides
//! ([`synched_default`]).
//!
//! The probe builds each type on a minimal server level; most mobs (and the player) cannot be
//! built there, so their synched data comes from the class's own definitions run on an
//! unconstructed instance ([`EntityType::built`] is `false`). Defaults chosen at random by a
//! class (a zombie villager's type) are therefore one sample, not a constant.

use crate::attributes::attribute_named;

/// Vanilla's mob category (`MobCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs, reason = "vanilla's category names")]
pub enum MobCategory {
    Monster,
    Creature,
    Ambient,
    Axolotls,
    UndergroundWaterCreature,
    WaterCreature,
    WaterAmbient,
    Misc,
    Unset,
}

/// Spigot's tracking-range class (`TrackingRange.getEntityTrackingRange`); the world
/// configuration gives each class a range in blocks (Paper defaults: players 128, animals 96,
/// monsters 96, misc 96, display 128, other 64), capped by vanilla's range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackingClass {
    /// Vanilla's range is 0: never tracked (markers).
    None,
    /// Players.
    Player,
    /// The ender dragon: the view distance.
    EnderDragon,
    /// Monsters, raiders and flying monsters.
    Monster,
    /// Animals, water animals and villagers.
    Animal,
    /// Item entities, experience orbs, item frames and paintings.
    Misc,
    /// Display entities.
    Display,
    /// Everything else.
    Other,
}

/// Paper's entity activation type (`ActivationType.activationTypeFor`), which picks the
/// activation range an entity uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs, reason = "Paper's activation type names")]
pub enum ActivationType {
    Water,
    FlyingMonster,
    Villager,
    Monster,
    Animal,
    Raider,
    Misc,
}

/// One entity type.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts the probe reads from the game"
)]
pub struct EntityType {
    /// Registry name, e.g. `minecraft:item`.
    pub name: &'static str,
    /// The entity class, without the `net.minecraft.world.entity.` prefix (`item.ItemEntity`).
    pub class: &'static str,
    /// Index into [`DATA_CLASSES`] of the nearest class of the type that declares synched data.
    pub data_class: u16,
    /// Bounding box width.
    pub width: f32,
    /// Bounding box height.
    pub height: f32,
    /// Eye height above the feet.
    pub eye_height: f32,
    /// The dimensions ignore the entity's scale.
    pub fixed: bool,
    /// Mob category.
    pub category: MobCategory,
    /// Vanilla's tracking range in chunks (Paper uses [`EntityType::tracking`] instead).
    pub client_tracking_range: u8,
    /// Ticks between position updates sent to viewers; `None` for entities that never move
    /// (item frames, paintings, leash knots).
    pub update_interval: Option<u16>,
    /// Whether motion is sent with position updates.
    pub track_deltas: bool,
    /// Immune to fire damage.
    pub fire_immune: bool,
    /// Saved with its chunk.
    pub serializable: bool,
    /// `/summon` may create it.
    pub summonable: bool,
    /// May spawn far from players (natural spawning).
    pub spawn_far_from_player: bool,
    /// Spigot's tracking-range class.
    pub tracking: TrackingClass,
    /// Paper's activation type.
    pub activation: ActivationType,
    /// Whether the probe built the type (its synched defaults come from a real entity).
    pub built: bool,
    /// The default attribute supplier of a living type: `(attribute id, base value)` for every
    /// instance it has, in attribute registry order; `None` for non-living types.
    pub attributes: Option<&'static [(u16, f64)]>,
}

impl EntityType {
    /// Whether the type is a living entity (it has a default attribute supplier).
    pub fn is_living(&self) -> bool {
        self.attributes.is_some()
    }

    /// The base value of attribute `id` in the type's default supplier, `None` when the type
    /// has no such instance.
    pub fn attribute_base(&self, id: u16) -> Option<f64> {
        self.attributes?
            .iter()
            .find(|(a, _)| *a == id)
            .map(|(_, base)| *base)
    }

    /// The base value of the attribute named `name` (e.g. `minecraft:max_health`).
    pub fn attribute_base_named(&self, name: &str) -> Option<f64> {
        self.attribute_base(crate::attributes::attribute_id(name)?)
    }

    /// The class that declares the type's last synched data fields.
    pub fn data_class(&self) -> &'static DataClass {
        &DATA_CLASSES[usize::from(self.data_class)]
    }
}

/// The player's dimensions in one pose (`Avatar.POSES`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoseDimensions {
    /// Pose name (`standing`, `crouching`, `swimming`, ...).
    pub pose: &'static str,
    /// Bounding box width.
    pub width: f32,
    /// Bounding box height.
    pub height: f32,
    /// Eye height.
    pub eye_height: f32,
}

/// The value a synched data accessor is defined with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DataDefault {
    /// An empty optional (no custom name, no block position, no entity).
    Absent,
    /// `byte`.
    Byte(i8),
    /// `int`, or a present `optional_unsigned_int`.
    Int(i32),
    /// `long`.
    Long(i64),
    /// `float`.
    Float(f32),
    /// `boolean`.
    Bool(bool),
    /// An item stack: item name and count (`minecraft:air`, 0 for the empty stack).
    Item(&'static str, u8),
    /// A block state id.
    State(u16),
    /// A text component's plain text.
    Text(&'static str),
    /// A vector or rotation (x, y, z).
    Vec3([f32; 3]),
    /// A quaternion (x, y, z, w).
    Quaternion([f32; 4]),
    /// A block position.
    BlockPos([i32; 3]),
    /// A particle type name.
    Particle(&'static str),
    /// A string, enum constant (lower case) or registry entry name.
    Name(&'static str),
    /// Anything else, as the probe's minified JSON (lists, villager data, codec output).
    Json(&'static str),
}

/// One synched data accessor of a class.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SynchedField {
    /// Index on the wire (`set_entity_data`).
    pub index: u8,
    /// The accessor's field name in the vanilla class (`DATA_HEALTH_ID`).
    pub name: &'static str,
    /// Serializer id (index into [`SERIALIZERS`]).
    pub serializer: u8,
    /// The value it is defined with.
    pub default: DataDefault,
}

impl SynchedField {
    /// The serializer's name (`byte`, `float`, `item_stack`, ...).
    pub fn serializer_name(&self) -> &'static str {
        SERIALIZERS[usize::from(self.serializer)]
    }
}

/// An entity class that declares synched data accessors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DataClass {
    /// Class name without the `net.minecraft.world.entity.` prefix (`Entity`, `LivingEntity`).
    pub name: &'static str,
    /// The nearest superclass that declares accessors (index into [`DATA_CLASSES`]).
    pub parent: Option<u16>,
    /// Its own accessors, in index order (continuing the parent's).
    pub fields: &'static [SynchedField],
}

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/entity_types.rs"]
mod types;

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/entity_data.rs"]
mod data;

pub use data::{DATA_CLASSES, SERIALIZERS};
pub use types::{ENTITY_TYPES, PLAYER_POSES};

/// The entity type with registry id `id`.
pub fn entity_type(id: u16) -> Option<&'static EntityType> {
    ENTITY_TYPES.get(usize::from(id))
}

/// The registry id of the entity type named `name` (e.g. `minecraft:tnt`).
pub fn entity_type_id(name: &str) -> Option<u16> {
    ENTITY_TYPES
        .iter()
        .position(|t| t.name == name)
        .and_then(|i| u16::try_from(i).ok())
}

/// The entity type named `name`.
pub fn entity_type_named(name: &str) -> Option<&'static EntityType> {
    entity_type(entity_type_id(name)?)
}

/// The data class named `name` (e.g. `LivingEntity`).
pub fn data_class_named(name: &str) -> Option<&'static DataClass> {
    DATA_CLASSES.iter().find(|c| c.name == name)
}

/// The full synched data layout of entity type `id`, index 0 first (its data class's chain
/// from `Entity` down). The defaults are the classes'; see [`synched_default`].
pub fn synched_layout(id: u16) -> Vec<&'static SynchedField> {
    let Some(entity) = entity_type(id) else {
        return Vec::new();
    };
    let mut chain = Vec::new();
    let mut class = Some(entity.data_class);
    while let Some(index) = class {
        let c = &DATA_CLASSES[usize::from(index)];
        chain.push(c);
        class = c.parent;
    }
    chain.iter().rev().flat_map(|c| c.fields.iter()).collect()
}

/// The field of entity type `id` whose vanilla accessor is named `name` (e.g. `DATA_FUSE_ID`).
pub fn synched_field(id: u16, name: &str) -> Option<&'static SynchedField> {
    synched_layout(id).into_iter().find(|f| f.name == name)
}

/// The value entity type `id` defines synched data `index` with (its class's default unless
/// the type overrides it).
pub fn synched_default(id: u16, index: u8) -> Option<DataDefault> {
    if let Some((_, values)) = data::OVERRIDES.iter().find(|(t, _)| *t == id)
        && let Some((_, value)) = values.iter().find(|(i, _)| *i == index)
    {
        return Some(*value);
    }
    synched_layout(id)
        .into_iter()
        .find(|f| f.index == index)
        .map(|f| f.default)
}

/// The player's dimensions in `pose` (`standing`, `crouching`, ...).
pub fn player_pose(pose: &str) -> Option<&'static PoseDimensions> {
    PLAYER_POSES.iter().find(|p| p.pose == pose)
}

/// The base value of attribute `name` for a player (the player's default supplier), or the
/// attribute's default when the player has no such instance.
pub fn player_attribute_base(name: &str) -> Option<f64> {
    let player = entity_type_named("minecraft:player")?;
    player
        .attribute_base_named(name)
        .or_else(|| attribute_named(name).map(|a| a.default))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::static_registry;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    fn id(name: &str) -> u16 {
        entity_type_id(name).unwrap()
    }

    #[test]
    fn tables_follow_the_registry() {
        let registry = static_registry("minecraft:entity_type").unwrap();
        assert_eq!(ENTITY_TYPES.len(), registry.len());
        for (index, t) in ENTITY_TYPES.iter().enumerate() {
            assert_eq!(Some(t.name), registry.entry(u32::try_from(index).unwrap()));
            // Every layout is contiguous from 0.
            let layout = synched_layout(u16::try_from(index).unwrap());
            for (i, f) in layout.iter().enumerate() {
                assert_eq!(usize::from(f.index), i, "{}", t.name);
            }
        }
        for c in DATA_CLASSES {
            for f in c.fields {
                assert!(usize::from(f.serializer) < SERIALIZERS.len());
            }
        }
    }

    #[test]
    fn entity_type_spot_values() {
        let item = entity_type_named("minecraft:item").unwrap();
        assert!(close(item.width, 0.25) && close(item.height, 0.25));
        assert_eq!(item.update_interval, Some(20));
        assert_eq!(item.tracking, TrackingClass::Misc);
        assert!(!item.is_living());
        let tnt = entity_type_named("minecraft:tnt").unwrap();
        assert!(close(tnt.width, 0.98) && close(tnt.height, 0.98));
        assert_eq!(tnt.update_interval, Some(10));
        assert!(tnt.fire_immune);
        assert_eq!(tnt.tracking, TrackingClass::Other);
        let falling = entity_type_named("minecraft:falling_block").unwrap();
        assert!(close(falling.width, 0.98) && close(falling.height, 0.98));
        assert_eq!(falling.update_interval, Some(20));
        let orb = entity_type_named("minecraft:experience_orb").unwrap();
        assert!(close(orb.width, 0.5) && close(orb.height, 0.5));
        assert_eq!(orb.tracking, TrackingClass::Misc);
        let player = entity_type_named("minecraft:player").unwrap();
        assert!(close(player.width, 0.6) && close(player.height, 1.8));
        assert!(close(player.eye_height, 1.62));
        assert_eq!(player.tracking, TrackingClass::Player);
        assert!(player.is_living() && !player.serializable && !player.summonable);
        let stand = entity_type_named("minecraft:armor_stand").unwrap();
        assert!(stand.is_living());
        assert_eq!(stand.tracking, TrackingClass::Other);
        let marker = entity_type_named("minecraft:marker").unwrap();
        assert_eq!(marker.tracking, TrackingClass::None);
        let zombie = entity_type_named("minecraft:zombie").unwrap();
        assert_eq!(zombie.tracking, TrackingClass::Monster);
        assert_eq!(zombie.activation, ActivationType::Monster);
        assert_eq!(
            entity_type_named("minecraft:item_frame")
                .unwrap()
                .update_interval,
            None
        );
        let crouching = player_pose("crouching").unwrap();
        assert!(close(crouching.height, 1.5) && close(crouching.eye_height, 1.27));
        assert!(close(player_pose("swimming").unwrap().height, 0.6));
    }

    #[test]
    fn player_supplier() {
        let player = entity_type_named("minecraft:player").unwrap();
        assert_eq!(
            player.attribute_base_named("minecraft:attack_damage"),
            Some(1.0)
        );
        let speed = player
            .attribute_base_named("minecraft:movement_speed")
            .unwrap();
        assert!((speed - 0.1).abs() < 1e-7);
        assert_eq!(
            player.attribute_base_named("minecraft:waypoint_transmit_range"),
            Some(60_000_000.0)
        );
        assert_eq!(
            player.attribute_base_named("minecraft:waypoint_receive_range"),
            Some(60_000_000.0)
        );
        assert_eq!(
            player.attribute_base_named("minecraft:max_health"),
            Some(20.0)
        );
        assert_eq!(
            player.attribute_base_named("minecraft:attack_speed"),
            Some(4.0)
        );
        assert_eq!(player.attribute_base_named("minecraft:luck"), Some(0.0));
        // Players have no follow range; the helper falls back to the attribute default.
        assert_eq!(player.attribute_base_named("minecraft:follow_range"), None);
        assert_eq!(player_attribute_base("minecraft:follow_range"), Some(32.0));
        // Non-living types have no supplier.
        assert!(
            entity_type_named("minecraft:item")
                .unwrap()
                .attribute_base_named("minecraft:max_health")
                .is_none()
        );
    }

    #[test]
    fn synched_layout_spot() {
        let item = synched_field(id("minecraft:item"), "DATA_ITEM").unwrap();
        assert_eq!(item.index, 8);
        assert_eq!(item.serializer_name(), "item_stack");
        assert_eq!(item.default, DataDefault::Item("minecraft:air", 0));
        let tnt = id("minecraft:tnt");
        let fuse = synched_field(tnt, "DATA_FUSE_ID").unwrap();
        assert_eq!((fuse.index, fuse.default), (8, DataDefault::Int(80)));
        let state = synched_field(tnt, "DATA_BLOCK_STATE_ID").unwrap();
        assert_eq!(state.index, 9);
        assert_eq!(state.serializer_name(), "block_state");
        assert_eq!(
            state.default,
            DataDefault::State(crate::blocks::default_state("minecraft:tnt").unwrap())
        );
        let player = id("minecraft:player");
        let flags = synched_field(player, "DATA_LIVING_ENTITY_FLAGS").unwrap();
        assert_eq!(flags.index, 8);
        let health = synched_field(player, "DATA_HEALTH_ID").unwrap();
        assert_eq!((health.index, health.default), (9, DataDefault::Float(1.0)));
        let absorption = synched_field(player, "DATA_PLAYER_ABSORPTION_ID").unwrap();
        assert_eq!(absorption.index, 17);
        assert_eq!(absorption.serializer_name(), "float");
        let shared = synched_field(player, "DATA_SHARED_FLAGS_ID").unwrap();
        assert_eq!((shared.index, shared.serializer_name()), (0, "byte"));
        assert_eq!(
            synched_field(player, "DATA_POSE").unwrap().default,
            DataDefault::Name("standing")
        );
        let falling = synched_field(id("minecraft:falling_block"), "DATA_START_POS").unwrap();
        assert_eq!(falling.index, 8);
        let orb = synched_field(id("minecraft:experience_orb"), "DATA_VALUE").unwrap();
        assert_eq!((orb.index, orb.default), (8, DataDefault::Int(0)));
        // Type overrides: air supply.
        assert_eq!(synched_default(player, 1), Some(DataDefault::Int(300)));
        assert_eq!(
            synched_default(id("minecraft:dolphin"), 1),
            Some(DataDefault::Int(4800))
        );
        assert_eq!(
            synched_default(id("minecraft:snowball"), 8),
            Some(DataDefault::Item("minecraft:snowball", 1))
        );
        assert_eq!(data_class_named("Entity").unwrap().fields.len(), 8);
        assert_eq!(data_class_named("LivingEntity").unwrap().fields[0].index, 8);
    }
}
