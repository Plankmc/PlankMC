//! The vehicle record (M11d SK-V): what a boat, chest boat, raft or minecart holds
//! beyond the common entity fields, and the stored compound it was decoded from.
//!
//! The record models the family data the vehicle simulation touches (a chest's container
//! keys, a minecart's display block and rotation flags, the hopper's enabled flag), the
//! synched hurt values of every vehicle and the leash of a leashable vehicle. The whole
//! stored compound is kept in [`Vehicle::raw`]: the codec in [`super::nbt`] writes a modeled
//! key back only when its value changed, so an untouched vehicle re-encodes byte for byte,
//! and keys this record does not model (a furnace's fuel, a TNT fuse, a spawner's data,
//! Paper's own keys) survive as they were stored.

use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use crate::entity::EntityBase;
use crate::entity::leash::LeashData;
use crate::entity::static_entity::{self, StaticValue};
use crate::world::BlockWorld;

/// The wood of a boat or raft, from the entity type name (`oak`, `dark_oak`, `bamboo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BoatWood {
    /// `minecraft:acacia_boat`.
    Acacia,
    /// `minecraft:bamboo_raft`.
    Bamboo,
    /// `minecraft:birch_boat`.
    Birch,
    /// `minecraft:cherry_boat`.
    Cherry,
    /// `minecraft:dark_oak_boat`.
    DarkOak,
    /// `minecraft:jungle_boat`.
    Jungle,
    /// `minecraft:mangrove_boat`.
    Mangrove,
    /// `minecraft:oak_boat`.
    Oak,
    /// `minecraft:pale_oak_boat`.
    PaleOak,
    /// `minecraft:poplar_boat`.
    Poplar,
    /// `minecraft:spruce_boat`.
    Spruce,
}

impl BoatWood {
    /// The wood named `name` (`oak`, `dark_oak`, ...; a `minecraft:` prefix is accepted).
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name.strip_prefix("minecraft:").unwrap_or(name) {
            "acacia" => Self::Acacia,
            "bamboo" => Self::Bamboo,
            "birch" => Self::Birch,
            "cherry" => Self::Cherry,
            "dark_oak" => Self::DarkOak,
            "jungle" => Self::Jungle,
            "mangrove" => Self::Mangrove,
            "oak" => Self::Oak,
            "pale_oak" => Self::PaleOak,
            "poplar" => Self::Poplar,
            "spruce" => Self::Spruce,
            _ => return None,
        })
    }

    /// The wood's registry name without the namespace (`oak`, `dark_oak`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Acacia => "acacia",
            Self::Bamboo => "bamboo",
            Self::Birch => "birch",
            Self::Cherry => "cherry",
            Self::DarkOak => "dark_oak",
            Self::Jungle => "jungle",
            Self::Mangrove => "mangrove",
            Self::Oak => "oak",
            Self::PaleOak => "pale_oak",
            Self::Poplar => "poplar",
            Self::Spruce => "spruce",
        }
    }
}

/// The seven minecart kinds, from the entity class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MinecartKind {
    /// `minecraft:minecart`.
    Rideable,
    /// `minecraft:chest_minecart`.
    Chest,
    /// `minecraft:furnace_minecart`.
    Furnace,
    /// `minecraft:hopper_minecart`.
    Hopper,
    /// `minecraft:tnt_minecart`.
    Tnt,
    /// `minecraft:spawner_minecart`.
    Spawner,
    /// `minecraft:command_block_minecart`.
    CommandBlock,
}

impl MinecartKind {
    /// The kind of the minecart class `class` (`vehicle.minecart.MinecartChest`).
    pub fn of_class(class: &str) -> Option<Self> {
        Some(match class {
            "vehicle.minecart.Minecart" => Self::Rideable,
            "vehicle.minecart.MinecartChest" => Self::Chest,
            "vehicle.minecart.MinecartFurnace" => Self::Furnace,
            "vehicle.minecart.MinecartHopper" => Self::Hopper,
            "vehicle.minecart.MinecartTNT" => Self::Tnt,
            "vehicle.minecart.MinecartSpawner" => Self::Spawner,
            "vehicle.minecart.MinecartCommandBlock" => Self::CommandBlock,
            _ => return None,
        })
    }

    /// The kind of the minecart item `name` (`minecraft:chest_minecart`), if it is one.
    pub fn of_item(name: &str) -> Option<Self> {
        Some(match name.strip_prefix("minecraft:").unwrap_or(name) {
            "minecart" => Self::Rideable,
            "chest_minecart" => Self::Chest,
            "furnace_minecart" => Self::Furnace,
            "hopper_minecart" => Self::Hopper,
            "tnt_minecart" => Self::Tnt,
            "spawner_minecart" => Self::Spawner,
            "command_block_minecart" => Self::CommandBlock,
            _ => return None,
        })
    }

    /// The size of the minecart's container, if it has one (a chest 27 slots, a hopper 5).
    pub const fn container_size(self) -> Option<usize> {
        match self {
            Self::Chest => Some(27),
            Self::Hopper => Some(5),
            _ => None,
        }
    }
}

/// The kind of a vehicle: its family and its stored type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VehicleKind {
    /// A boat, chest boat, raft or chest raft.
    Boat {
        /// The wood.
        wood: BoatWood,
        /// Whether it is the chest variant (`ChestBoat` or `ChestRaft`).
        chest: bool,
    },
    /// A minecart of one of the seven kinds.
    Minecart(MinecartKind),
}

impl VehicleKind {
    /// The vehicle kind a stack spawns: 26.3 by the item (`BoatItem`/`MinecartItem`'s own
    /// type), 26.4 by the stack's `entity_data` type (`TypedEntityData.getType`), `None`
    /// when there is none or it is no vehicle.
    pub fn of_stack(stack: &plank_items::ItemStack) -> Option<Self> {
        if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
            let plank_items::ComponentValue::EntityData(data) =
                stack.get(plank_items::ComponentType::ENTITY_DATA)?
            else {
                return None;
            };
            Self::of_name(data.kind.name())
        } else {
            Self::of_name(stack.item().name())
        }
    }

    /// The minecart kind a stack spawns (see [`Self::of_stack`]).
    pub fn minecart_of_stack(stack: &plank_items::ItemStack) -> Option<MinecartKind> {
        match Self::of_stack(stack) {
            Some(Self::Minecart(kind)) => Some(kind),
            _ => None,
        }
    }

    /// The kind of the modern entity type `name` (`minecraft:oak_chest_boat`), if it is a
    /// vehicle.
    pub fn of_name(name: &str) -> Option<Self> {
        let entity = plank_data::entities::entity_type_named(name)?;
        let class = entity.class;
        if class.starts_with("vehicle.boat.") {
            let short = entity.name.strip_prefix("minecraft:")?;
            let chest = class.ends_with("ChestBoat") || class.ends_with("ChestRaft");
            let wood = short
                .strip_suffix("_chest_boat")
                .or_else(|| short.strip_suffix("_boat"))
                .or_else(|| short.strip_suffix("_chest_raft"))
                .or_else(|| short.strip_suffix("_raft"))?;
            Some(Self::Boat {
                wood: BoatWood::from_name(wood).unwrap_or(BoatWood::Oak),
                chest,
            })
        } else if class.starts_with("vehicle.minecart.") {
            Some(Self::Minecart(MinecartKind::of_class(class)?))
        } else {
            None
        }
    }

    /// The kind of a stored compound with the type name `id`, reading the legacy forms
    /// the datafixers would rewrite: `minecraft:boat` and `minecraft:chest_boat` with a
    /// `Type` wood string, and the old `Minecart` with a `Type` int (1 chest, 2 furnace,
    /// else plain). The stored compound keeps the legacy keys.
    pub fn of_stored(id: &str, stored: &Compound) -> Option<Self> {
        match id {
            "minecraft:boat" => Some(Self::Boat {
                wood: legacy_wood(stored),
                chest: false,
            }),
            "minecraft:chest_boat" => Some(Self::Boat {
                wood: legacy_wood(stored),
                chest: true,
            }),
            "Minecart" => Some(Self::Minecart(match stored.int("Type").unwrap_or(0) {
                1 => MinecartKind::Chest,
                2 => MinecartKind::Furnace,
                _ => MinecartKind::Rideable,
            })),
            _ => Self::of_name(id),
        }
    }

    /// The size of the vehicle's container, if it has one.
    pub const fn container_size(self) -> Option<usize> {
        match self {
            Self::Boat { chest: true, .. } => Some(27),
            Self::Boat { chest: false, .. } => None,
            Self::Minecart(kind) => kind.container_size(),
        }
    }

    /// The entity type name (`minecraft:oak_boat`, `minecraft:spawner_minecart`).
    pub fn entity_name(self) -> String {
        match self {
            Self::Boat { wood, chest } => match (wood, chest) {
                (BoatWood::Bamboo, false) => "minecraft:bamboo_raft".to_owned(),
                (BoatWood::Bamboo, true) => "minecraft:bamboo_chest_raft".to_owned(),
                (wood, false) => format!("minecraft:{}_boat", wood.name()),
                (wood, true) => format!("minecraft:{}_chest_boat", wood.name()),
            },
            Self::Minecart(kind) => format!(
                "minecraft:{}",
                match kind {
                    MinecartKind::Rideable => "minecart",
                    MinecartKind::Chest => "chest_minecart",
                    MinecartKind::Furnace => "furnace_minecart",
                    MinecartKind::Hopper => "hopper_minecart",
                    MinecartKind::Tnt => "tnt_minecart",
                    MinecartKind::Spawner => "spawner_minecart",
                    MinecartKind::CommandBlock => "command_block_minecart",
                }
            ),
        }
    }

    /// Creates a fresh vehicle of this kind at `pos`, facing `yaw`, and adds it to the level:
    /// the one spawn path of the boat and minecart items, the dispenser rows and summoning
    /// code that starts from an item. The UUID is drawn from the level's entity random like
    /// the other non-mob spawns; a chest boat and a container minecart start with an empty
    /// container. `None` when the type is not in the registry.
    pub fn spawn(self, world: &mut dyn BlockWorld, pos: Vec3, yaw: f32) -> Option<i32> {
        let name = self.entity_name();
        let type_id = crate::entity::types::type_id(&name)?;
        let info = crate::entity::types::info(type_id)?;
        let id = world.context().entity_ids.next();
        let uuid = crate::util::uuid::insecure_uuid(&mut world.context().entity_random);
        let mut base = EntityBase::new(id, uuid, type_id, pos, info.width, info.height);
        base.yaw = yaw;
        base.old_yaw = yaw;
        let data = match self {
            Self::Boat { chest, .. } => VehicleData::Boat(BoatData {
                container: chest.then(ContainerData::default),
                ..BoatData::default()
            }),
            Self::Minecart(kind) => VehicleData::Minecart(MinecartData {
                container: kind.container_size().map(|_| ContainerData::default()),
                ..MinecartData::default()
            }),
        };
        let vehicle = Vehicle {
            kind: self,
            damage: 0.0,
            hurt_time: 0,
            hurt_dir: 1,
            data,
            leash: None,
            raw: Compound::new().with("id", name.as_str()),
        };
        Some(crate::entity::add_fresh_entity(
            world,
            crate::entity::Entity {
                base,
                kind: crate::entity::EntityKind::Vehicle(vehicle),
            },
        ))
    }

    /// The item the vehicle drops when destroyed (`getDropItem`): the boat or chest boat of
    /// its wood (a raft for bamboo), the minecart of its kind (a spawner or command block
    /// minecart drops a plain one).
    pub fn drop_item(self) -> String {
        match self {
            Self::Boat { wood, chest } => match (wood, chest) {
                (BoatWood::Bamboo, false) => "minecraft:bamboo_raft".to_owned(),
                (BoatWood::Bamboo, true) => "minecraft:bamboo_chest_raft".to_owned(),
                (wood, false) => format!("minecraft:{}_boat", wood.name()),
                (wood, true) => format!("minecraft:{}_chest_boat", wood.name()),
            },
            Self::Minecart(kind) => {
                let name = match kind {
                    MinecartKind::Rideable | MinecartKind::Spawner | MinecartKind::CommandBlock => {
                        "minecart"
                    }
                    MinecartKind::Chest => "chest_minecart",
                    MinecartKind::Furnace => "furnace_minecart",
                    MinecartKind::Hopper => "hopper_minecart",
                    MinecartKind::Tnt => "tnt_minecart",
                };
                format!("minecraft:{name}")
            }
        }
    }
}

/// The wood of a legacy boat: its `Type` string, oak when missing or unknown.
fn legacy_wood(stored: &Compound) -> BoatWood {
    stored
        .string("Type")
        .and_then(BoatWood::from_name)
        .unwrap_or(BoatWood::Oak)
}

/// A container's saved keys: the loot table and seed, or the item list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContainerData {
    /// The `LootTable` name, when the contents come from a loot table.
    pub loot_table: Option<String>,
    /// The `LootTableSeed`, 0 when absent.
    pub loot_table_seed: i64,
    /// The `Items` list kept verbatim (a list of `ItemStackWithSlot` compounds): the
    /// entry's own key order and any component are preserved (D9).
    pub items: Option<Tag>,
}

impl ContainerData {
    /// The container's `size` slots, decoded from the kept `Items` list: an entry outside
    /// the container is ignored, one that does not decode stays locked.
    pub fn slots(&self, size: usize) -> Vec<plank_items::ItemSlot> {
        let list: &[Tag] = match &self.items {
            Some(Tag::List(list)) => list,
            _ => &[],
        };
        plank_items::slot::decode_slot_list(list, size).0
    }

    /// Writes `slots` back as the `Items` list: the non-empty entries with their `Slot`
    /// index, in slot order (an all-empty container has no list).
    pub fn set_slots(&mut self, slots: &[plank_items::ItemSlot]) {
        let mut list = Vec::new();
        for (index, slot) in slots.iter().enumerate() {
            let Some(mut compound) = slot.to_nbt().ok().flatten() else {
                continue;
            };
            compound.insert("Slot", Tag::Byte(i8::try_from(index).unwrap_or(i8::MAX)));
            list.push(Tag::Compound(compound));
        }
        self.items = (!list.is_empty()).then_some(Tag::List(list));
    }
}

/// `AbstractBoat.Status`: the boat's medium this tick, from the water levels
/// sampled across its box.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BoatStatus {
    /// Floating on water.
    InWater,
    /// The box top is under a water source.
    UnderWater,
    /// The box top is under flowing water.
    UnderFlowingWater,
    /// Resting on a block (its friction is above zero).
    OnLand,
    /// In the air.
    #[default]
    InAir,
}

/// A boat's own state: the synched values and the per-tick motion memory
/// (`AbstractBoat`'s fields, none of them saved).
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent input and column flags"
)]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoatData {
    /// `DATA_ID_BUBBLE_TIME`, synched and not saved.
    pub bubble_time: i32,
    /// `DATA_ID_PADDLE_LEFT`, synched and not saved.
    pub paddle_left: bool,
    /// `DATA_ID_PADDLE_RIGHT`, synched and not saved.
    pub paddle_right: bool,
    /// A chest boat's container keys.
    pub container: Option<ContainerData>,
    /// `status`: the medium, computed at the top of the tick (null before the first tick).
    pub status: Option<BoatStatus>,
    /// `oldStatus`: the status at the previous tick.
    pub old_status: Option<BoatStatus>,
    /// `waterLevel`: the highest water top found by the last status scan.
    pub water_level: f64,
    /// `landFriction`: the ground friction of the last `ON_LAND` scan.
    pub land_friction: f32,
    /// `lastYd`: the motion's y before the last move (the water-level scan range).
    pub last_yd: f64,
    /// `deltaRotation`: the turn applied this tick, decayed by the friction.
    pub delta_rotation: f32,
    /// `outOfControlTicks`: ticks spent under water (eject at 60).
    pub out_of_control_ticks: f32,
    /// `inputLeft`.
    pub input_left: bool,
    /// `inputRight`.
    pub input_right: bool,
    /// `inputUp`.
    pub input_up: bool,
    /// `inputDown`.
    pub input_down: bool,
    /// `isAboveBubbleColumn`.
    pub is_above_bubble_column: bool,
    /// `bubbleColumnDirectionIsDown`.
    pub bubble_column_direction_is_down: bool,
    /// `paddlePositions`: the two paddles' sweep phase (radians), reset while a paddle is
    /// idle (M11d BT: the paddle sound at the quarter turn).
    pub paddle_positions: [f32; 2],
}

/// A minecart's own state.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent minecart flags"
)]
pub struct MinecartData {
    /// `DisplayState`, a block state (the custom display block).
    pub display_state: Option<u16>,
    /// `DisplayOffset`, as stored; the type's synched default applies when absent.
    pub display_offset: Option<i32>,
    /// `FlippedRotation`.
    pub flipped_rotation: bool,
    /// `HasTicked`.
    pub has_ticked: bool,
    /// A chest or hopper minecart's container keys.
    pub container: Option<ContainerData>,
    /// A hopper minecart's `Enabled` (default true); read for every minecart, encoded
    /// only for a hopper.
    pub enabled: bool,
    /// `MinecartTNT.ignitionSource`: the source that primed the TNT (not saved; lost on a
    /// reload like vanilla's field).
    pub ignition_source: Option<crate::living::damage::DamageSource>,
    /// `MinecartCommandBlock.lastActivated`: the tick of the last command run (not saved).
    pub last_activated: i32,
    /// `onRails`: set every tick from the rail under the cart (M11d MC; not saved).
    pub on_rails: bool,
}

impl Default for MinecartData {
    fn default() -> Self {
        Self {
            display_state: None,
            display_offset: None,
            flipped_rotation: false,
            has_ticked: false,
            container: None,
            enabled: true,
            ignition_source: None,
            last_activated: 0,
            on_rails: false,
        }
    }
}

/// The family data of a vehicle.
#[derive(Debug, Clone, PartialEq)]
pub enum VehicleData {
    /// A boat, chest boat, raft or chest raft.
    Boat(BoatData),
    /// A minecart.
    Minecart(MinecartData),
}

/// A stored boat or minecart, decoded from its compound.
#[derive(Debug, Clone, PartialEq)]
pub struct Vehicle {
    /// The family and stored type.
    pub kind: VehicleKind,
    /// `DATA_ID_DAMAGE` (accumulated hit damage), synched and not saved.
    pub damage: f32,
    /// `DATA_ID_HURT` (the hurt wobble timer), synched and not saved.
    pub hurt_time: i32,
    /// `DATA_ID_HURTDIR` (the hurt wobble direction), synched and not saved; 1 by
    /// default.
    pub hurt_dir: i32,
    /// The family data.
    pub data: VehicleData,
    /// The `leash` key as typed data (a holder UUID or a knot block, the saved forms of
    /// [`LeashData`]), `None` when the vehicle has no leash key. Runtime fields (the
    /// angular momentum, the resolved flag) are not saved, so a load starts fresh.
    pub leash: Option<LeashData>,
    /// The whole stored compound, written back with the modeled keys updated in place.
    pub raw: Compound,
}

impl Vehicle {
    /// Loads the decoded `loaded` onto this live vehicle: the synched values no stored key
    /// holds (the hit's wobble and damage, a boat's paddles and bubble time) stay as they
    /// are, as `Entity.load` leaves them.
    pub(crate) fn load_over(&mut self, loaded: Self) {
        let held = std::mem::replace(self, loaded);
        self.damage = held.damage;
        self.hurt_time = held.hurt_time;
        self.hurt_dir = held.hurt_dir;
        if let (VehicleData::Boat(new), VehicleData::Boat(old)) = (&mut self.data, held.data) {
            new.paddle_left = old.paddle_left;
            new.paddle_right = old.paddle_right;
            new.bubble_time = old.bubble_time;
        }
    }

    /// The stored entity type name (`id`), modern or legacy.
    pub fn id(&self) -> Option<&str> {
        self.raw.string("id")
    }

    /// The boat data, for a boat family.
    pub const fn boat(&self) -> Option<&BoatData> {
        match &self.data {
            VehicleData::Boat(data) => Some(data),
            VehicleData::Minecart(_) => None,
        }
    }

    /// The minecart data, for a minecart.
    pub const fn minecart(&self) -> Option<&MinecartData> {
        match &self.data {
            VehicleData::Boat(_) => None,
            VehicleData::Minecart(data) => Some(data),
        }
    }

    /// The container data, when the vehicle has a container.
    pub fn container(&self) -> Option<&ContainerData> {
        match &self.data {
            VehicleData::Boat(data) => data.container.as_ref(),
            VehicleData::Minecart(data) => data.container.as_ref(),
        }
    }

    /// The number of slots of the container, from the kind.
    pub const fn container_size(&self) -> Option<usize> {
        self.kind.container_size()
    }

    /// The synched values derived from the record and its stored kind keys, by accessor name
    /// (defaults included): the shared common keys, the hurt wobble and damage every vehicle
    /// syncs, then the family's (boat paddles and bubble time; a minecart's display block and
    /// offset, a command block's command and last output).
    pub fn named_values(&self, _type_id: i32) -> Vec<(&'static str, StaticValue)> {
        let raw = &self.raw;
        let mut out = static_entity::common_values(raw, false, false);
        out.push(("DATA_ID_HURT", StaticValue::Int(self.hurt_time)));
        out.push(("DATA_ID_HURTDIR", StaticValue::Int(self.hurt_dir)));
        out.push(("DATA_ID_DAMAGE", StaticValue::Float(self.damage)));
        match &self.data {
            VehicleData::Boat(data) => {
                out.push((
                    "DATA_ID_PADDLE_LEFT",
                    StaticValue::Boolean(data.paddle_left),
                ));
                out.push((
                    "DATA_ID_PADDLE_RIGHT",
                    StaticValue::Boolean(data.paddle_right),
                ));
                out.push(("DATA_ID_BUBBLE_TIME", StaticValue::Int(data.bubble_time)));
            }
            VehicleData::Minecart(_) => {
                let display = raw.get("DisplayState").and_then(static_entity::block_state);
                out.push((
                    "DATA_ID_CUSTOM_DISPLAY_BLOCK",
                    StaticValue::OptionalBlockState(display.filter(|state| *state != 0)),
                ));
                if let Some(offset) = raw.int("DisplayOffset") {
                    out.push(("DATA_ID_DISPLAY_OFFSET", StaticValue::Int(offset)));
                }
                if let Some(fuse) = raw.int("fuse") {
                    out.push(("DATA_ID_FUSE", StaticValue::Int(fuse)));
                }
                // A command cart's two fields are always present (their defaults are the
                // empty command and output): the pairing omits defaults, an update sends
                // a field cleared back to its default.
                if matches!(self.kind, VehicleKind::Minecart(MinecartKind::CommandBlock)) {
                    out.push((
                        "DATA_ID_COMMAND_NAME",
                        StaticValue::String(raw.string("Command").unwrap_or_default().to_owned()),
                    ));
                    // The synched output is the command block's `getLastOutput`: empty
                    // while the output is not tracked.
                    let output = if raw.boolean("TrackOutput").unwrap_or(true) {
                        raw.get("LastOutput")
                            .and_then(static_entity::component)
                            .unwrap_or_else(|| Tag::String(String::new()))
                    } else {
                        Tag::String(String::new())
                    };
                    out.push(("DATA_ID_LAST_OUTPUT", StaticValue::Component(output)));
                }
            }
        }
        out
    }

    /// The values of [`Vehicle::named_values`] that differ from the type's defaults, in index
    /// order (the pairing's `set_entity_data`).
    pub fn synched_values(&self, type_id: i32) -> Vec<(u8, StaticValue)> {
        static_entity::filter_defaults(self.named_values(type_id), type_id)
    }
}
