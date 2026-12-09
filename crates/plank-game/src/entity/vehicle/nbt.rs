//! The vehicle disk codec (M11d SK-V): reads a stored boat or minecart compound into
//! the [`Vehicle`] record and writes it back.
//!
//! Reading is lenient, like vanilla's `ValueInput` getters: a missing key takes the
//! default, and any numeric tag type is accepted for a number. The whole compound is
//! kept in [`Vehicle::raw`], so keys this codec does not model stay stored.
//!
//! Writing puts a modeled key back only when its value changed since the read: an
//! untouched record returns its stored compound byte for byte (key order, tag types, an
//! empty `Passengers` list and legacy ids included). A changed key keeps its stored
//! position; a key that becomes present is inserted in vanilla's kind-key order.

use plank_nbt::{Compound, Tag};

use super::record::{
    BoatData, ContainerData, MinecartData, MinecartKind, Vehicle, VehicleData, VehicleKind,
};
use crate::entity::nbt::{read_state_tag, state_tag};

/// The kind keys in vanilla's write order (a container's from `ContainerEntity`, a
/// minecart's display keys from `AbstractMinecart`, `Enabled` from a hopper minecart,
/// `Passengers` last from `Entity.saveWithoutId`).
const KIND_ORDER: &[&str] = &[
    "DisplayState",
    "DisplayOffset",
    "FlippedRotation",
    "HasTicked",
    "LootTable",
    "LootTableSeed",
    "Items",
    "Enabled",
    "Passengers",
];

/// The keys [`encode`] may write, in vanilla's kind-key order (later integration passes
/// them as kind keys so they do not land in the unknown-key set).
pub fn modeled_keys(kind: VehicleKind) -> Vec<&'static str> {
    let mut keys = Vec::new();
    if matches!(kind, VehicleKind::Minecart(_)) {
        keys.extend([
            "DisplayState",
            "DisplayOffset",
            "FlippedRotation",
            "HasTicked",
        ]);
    }
    if kind.container_size().is_some() {
        keys.extend(["LootTable", "LootTableSeed", "Items"]);
    }
    if matches!(kind, VehicleKind::Minecart(MinecartKind::Hopper)) {
        keys.push("Enabled");
    }
    keys
}

/// Decodes a stored boat or minecart compound, `None` for any other entity type.
pub fn decode(stored: &Compound) -> Option<Vehicle> {
    let id = stored.string("id")?;
    let kind = VehicleKind::of_stored(id, stored)?;
    let data = match kind {
        VehicleKind::Boat { chest, .. } => VehicleData::Boat(BoatData {
            container: chest.then(|| decode_container(stored)),
            ..BoatData::default()
        }),
        VehicleKind::Minecart(kind) => VehicleData::Minecart(MinecartData {
            display_state: stored.get("DisplayState").and_then(read_state_tag),
            display_offset: stored.int("DisplayOffset"),
            flipped_rotation: stored.boolean("FlippedRotation").unwrap_or(false),
            has_ticked: stored.boolean("HasTicked").unwrap_or(false),
            container: kind.container_size().map(|_| decode_container(stored)),
            enabled: stored.boolean("Enabled").unwrap_or(true),
        }),
    };
    Some(Vehicle {
        kind,
        damage: 0.0,
        hurt_time: 0,
        hurt_dir: 1,
        passengers: passengers(stored),
        data,
        raw: stored.clone(),
    })
}

/// `ContainerEntity.readChestVehicleSaveData`: the loot table and seed, or the item list.
fn decode_container(stored: &Compound) -> ContainerData {
    ContainerData {
        loot_table: stored.string("LootTable").map(str::to_owned),
        loot_table_seed: stored.long("LootTableSeed").unwrap_or(0),
        items: stored.get("Items").cloned(),
    }
}

/// The stored `Passengers` compounds, in order (other tags are kept in the raw list).
fn passengers(stored: &Compound) -> Vec<Compound> {
    stored.list("Passengers").map_or_else(Vec::new, |list| {
        list.iter().filter_map(Tag::as_compound).cloned().collect()
    })
}

/// The stored compound with the modeled keys written back (see the module docs).
pub fn encode(vehicle: &Vehicle) -> Compound {
    let mut out = vehicle.raw.clone();
    match (&vehicle.data, vehicle.kind) {
        (VehicleData::Boat(data), _) => {
            if let Some(container) = &data.container {
                write_container(&mut out, container);
            }
        }
        (VehicleData::Minecart(data), kind) => {
            write_state(&mut out, "DisplayState", data.display_state);
            write_int(&mut out, "DisplayOffset", data.display_offset);
            write_bool(&mut out, "FlippedRotation", data.flipped_rotation, false);
            write_bool(&mut out, "HasTicked", data.has_ticked, false);
            if let Some(container) = &data.container {
                write_container(&mut out, container);
            }
            if matches!(kind, VehicleKind::Minecart(MinecartKind::Hopper)) {
                write_bool(&mut out, "Enabled", data.enabled, true);
            }
        }
    }
    write_passengers(&mut out, &vehicle.passengers);
    out
}

// =============================================================================================
// Writers: a key is left untouched when the stored value already equals the record's
// =============================================================================================

/// The rank of a kind key in [`KIND_ORDER`], `None` for a common or unknown key.
fn rank(key: &str) -> Option<usize> {
    KIND_ORDER.iter().position(|k| *k == key)
}

/// Stores `value` under `key`, keeping the key's position when it exists and inserting it
/// before the first kind key that vanilla writes after it otherwise.
fn put_modeled(out: &mut Compound, key: &str, value: Tag) {
    if out.contains_key(key) {
        out.insert(key, value);
        return;
    }
    let position = rank(key).and_then(|key_rank| {
        out.iter().position(|(existing, _)| {
            rank(existing).is_some_and(|existing_rank| existing_rank > key_rank)
        })
    });
    let Some(position) = position else {
        out.insert(key, value);
        return;
    };
    let mut rebuilt = Compound::new();
    for (index, (existing, tag)) in out.iter().enumerate() {
        if index == position {
            rebuilt.insert(key, value.clone());
        }
        rebuilt.insert(existing, tag.clone());
    }
    *out = rebuilt;
}

fn write_int(out: &mut Compound, key: &str, value: Option<i32>) {
    if out.int(key) == value {
        return;
    }
    match value {
        Some(value) => put_modeled(out, key, Tag::Int(value)),
        None => {
            out.remove(key);
        }
    }
}

fn write_bool(out: &mut Compound, key: &str, value: bool, default: bool) {
    if out.boolean(key).unwrap_or(default) == value {
        return;
    }
    put_modeled(out, key, Tag::Byte(i8::from(value)));
}

fn write_state(out: &mut Compound, key: &str, state: Option<u16>) {
    if out.get(key).and_then(read_state_tag) == state {
        return;
    }
    match state {
        Some(state) => put_modeled(out, key, state_tag(state)),
        None => {
            out.remove(key);
        }
    }
}

/// `ContainerEntity.addChestVehicleSaveData`: the loot table and its nonzero seed, or the
/// item list.
fn write_container(out: &mut Compound, container: &ContainerData) {
    if out.string("LootTable") != container.loot_table.as_deref() {
        match &container.loot_table {
            Some(name) => put_modeled(out, "LootTable", Tag::String(name.clone())),
            None => {
                out.remove("LootTable");
            }
        }
    }
    if out.long("LootTableSeed").unwrap_or(0) != container.loot_table_seed {
        if container.loot_table.is_some() && container.loot_table_seed != 0 {
            put_modeled(out, "LootTableSeed", Tag::Long(container.loot_table_seed));
        } else {
            out.remove("LootTableSeed");
        }
    }
    if out.get("Items") == container.items.as_ref() {
        return;
    }
    match &container.items {
        Some(items) => put_modeled(out, "Items", items.clone()),
        None => {
            out.remove("Items");
        }
    }
}

/// Writes `Passengers` (vanilla drops an empty list, but an untouched empty or odd stored
/// list is kept).
fn write_passengers(out: &mut Compound, passengers: &[Compound]) {
    let stored: Vec<Compound> = out.list("Passengers").map_or_else(Vec::new, |list| {
        list.iter().filter_map(Tag::as_compound).cloned().collect()
    });
    if stored == passengers {
        return;
    }
    if passengers.is_empty() {
        out.remove("Passengers");
    } else {
        put_modeled(
            out,
            "Passengers",
            Tag::List(passengers.iter().cloned().map(Tag::Compound).collect()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::vehicle::record::BoatWood;

    fn doubles(v: [f64; 3]) -> Tag {
        Tag::List(v.iter().map(|&c| Tag::Double(c)).collect())
    }

    fn stored(id: &str) -> Compound {
        Compound::new()
            .with("id", id)
            .with("Pos", doubles([0.5, -60.0, 0.5]))
            .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
    }

    fn bytes(compound: &Compound) -> Vec<u8> {
        plank_nbt::to_network_bytes(&Tag::Compound(compound.clone())).unwrap()
    }

    /// Decodes, re-encodes and checks the bytes are unchanged; returns the record.
    fn round_trip(stored: &Compound) -> Vehicle {
        let vehicle = decode(stored).expect("a vehicle");
        let encoded = encode(&vehicle);
        assert_eq!(bytes(&encoded), bytes(stored), "{stored:?}");
        vehicle
    }

    /// The M10 stored shapes (the static entity tests) keep their bytes.
    #[test]
    fn boats_and_chest_boats_round_trip() {
        let woods = [
            ("acacia", BoatWood::Acacia),
            ("birch", BoatWood::Birch),
            ("cherry", BoatWood::Cherry),
            ("dark_oak", BoatWood::DarkOak),
            ("jungle", BoatWood::Jungle),
            ("mangrove", BoatWood::Mangrove),
            ("oak", BoatWood::Oak),
            ("pale_oak", BoatWood::PaleOak),
            ("poplar", BoatWood::Poplar),
            ("spruce", BoatWood::Spruce),
        ];
        for (name, wood) in woods {
            for (suffix, chest) in [("_boat", false), ("_chest_boat", true)] {
                let id = format!("minecraft:{name}{suffix}");
                assert_eq!(
                    round_trip(&stored(&id)).kind,
                    VehicleKind::Boat { wood, chest },
                    "{id}"
                );
            }
        }
        for (id, chest) in [
            ("minecraft:bamboo_raft", false),
            ("minecraft:bamboo_chest_raft", true),
        ] {
            assert_eq!(
                round_trip(&stored(id)).kind,
                VehicleKind::Boat {
                    wood: BoatWood::Bamboo,
                    chest
                },
                "{id}"
            );
        }

        // The M10 static view shape: a minimal stored boat, keys not in vanilla order.
        let minimal = Compound::new()
            .with("Pos", doubles([3.5, -60.0, 3.5]))
            .with("UUID", Tag::IntArray(vec![3, 3, 3, 3]))
            .with("id", "minecraft:oak_boat");
        round_trip(&minimal);

        // A named boat with keys the codec does not model (Invisible is not a boat key).
        let named = stored("minecraft:oak_boat")
            .with("CustomName", "Ferry")
            .with("Silent", true)
            .with("NoGravity", true)
            .with("Invisible", true);
        let vehicle = round_trip(&named);
        assert_eq!(vehicle.damage, 0.0);
        assert_eq!(vehicle.hurt_time, 0);
        assert_eq!(vehicle.hurt_dir, 1);
        assert_eq!(vehicle.raw.boolean("Invisible"), Some(true));

        // A chest boat's empty item list is a modeled container, not a default.
        let chest = stored("minecraft:oak_chest_boat").with("Items", Tag::List(Vec::new()));
        let vehicle = round_trip(&chest);
        assert_eq!(
            vehicle.container(),
            Some(&ContainerData {
                loot_table: None,
                loot_table_seed: 0,
                items: Some(Tag::List(Vec::new())),
            })
        );
        assert_eq!(vehicle.container_size(), Some(27));
    }

    #[test]
    fn minecart_kinds_round_trip() {
        for (id, kind) in [
            ("minecraft:minecart", MinecartKind::Rideable),
            ("minecraft:chest_minecart", MinecartKind::Chest),
            ("minecraft:furnace_minecart", MinecartKind::Furnace),
            ("minecraft:hopper_minecart", MinecartKind::Hopper),
            ("minecraft:tnt_minecart", MinecartKind::Tnt),
            ("minecraft:spawner_minecart", MinecartKind::Spawner),
            (
                "minecraft:command_block_minecart",
                MinecartKind::CommandBlock,
            ),
        ] {
            let vehicle = round_trip(&stored(id));
            assert_eq!(vehicle.kind, VehicleKind::Minecart(kind), "{id}");
            assert_eq!(vehicle.container_size(), kind.container_size(), "{id}");
        }
    }

    /// The M10 minecart capture: display block and offset, the container keys and the
    /// hopper flag.
    #[test]
    fn minecart_display_and_container_keys() {
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let cart = stored("minecraft:minecart")
            .with("DisplayState", "minecraft:stone")
            .with("DisplayOffset", 3_i32)
            .with("FlippedRotation", true)
            .with("HasTicked", true);
        let vehicle = round_trip(&cart);
        let data = vehicle.minecart().unwrap();
        assert_eq!(data.display_state, Some(stone));
        assert_eq!(data.display_offset, Some(3));
        assert!(data.flipped_rotation && data.has_ticked);

        // A furnace's offset equal to its own default is kept as stored.
        let furnace = stored("minecraft:furnace_minecart")
            .with("Fuel", 100_i16)
            .with("DisplayOffset", 6_i32);
        assert_eq!(
            round_trip(&furnace).minecart().unwrap().display_offset,
            Some(6)
        );

        // A compound DisplayState is ignored on read (Paper ignores it) and kept.
        let ignored = stored("minecraft:minecart").with(
            "DisplayState",
            Compound::new().with("Name", "minecraft:stone"),
        );
        let vehicle = round_trip(&ignored);
        assert_eq!(vehicle.minecart().unwrap().display_state, None);

        let items = Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("Slot", 2_i8)
                .with("id", "minecraft:diamond")
                .with("count", 3_i32),
        )]);
        let chest = stored("minecraft:chest_minecart").with("Items", items.clone());
        let vehicle = round_trip(&chest);
        assert_eq!(vehicle.container().unwrap().items, Some(items));
        assert_eq!(vehicle.container_size(), Some(27));

        let hopper = stored("minecraft:hopper_minecart")
            .with("LootTable", "minecraft:chests/abandoned_mineshaft")
            .with("LootTableSeed", 42_i64)
            .with("Enabled", false);
        let vehicle = round_trip(&hopper);
        let data = vehicle.minecart().unwrap();
        let container = data.container.as_ref().unwrap();
        assert_eq!(
            container.loot_table.as_deref(),
            Some("minecraft:chests/abandoned_mineshaft")
        );
        assert_eq!(container.loot_table_seed, 42);
        assert!(!data.enabled);
        assert_eq!(vehicle.container_size(), Some(5));
    }

    /// The datafixers Plank does not run: the old boat ids with a `Type` wood string and
    /// the old `Minecart` with a `Type` int.
    #[test]
    fn legacy_boat_and_minecart_forms_decode() {
        let boat = Compound::new()
            .with("id", "minecraft:boat")
            .with("Type", "spruce")
            .with("Pos", doubles([0.5, -60.0, 0.5]))
            .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]));
        assert_eq!(
            round_trip(&boat).kind,
            VehicleKind::Boat {
                wood: BoatWood::Spruce,
                chest: false
            }
        );
        let chest = boat
            .clone()
            .with("id", "minecraft:chest_boat")
            .with("Type", "bamboo");
        assert_eq!(
            round_trip(&chest).kind,
            VehicleKind::Boat {
                wood: BoatWood::Bamboo,
                chest: true
            }
        );
        // A missing or unknown wood is oak (the datafixer's default).
        let unknown = boat.clone().with("Type", "maple");
        assert_eq!(
            round_trip(&unknown).kind,
            VehicleKind::Boat {
                wood: BoatWood::Oak,
                chest: false
            }
        );
        for (stored_type, kind) in [
            (1_i32, MinecartKind::Chest),
            (2, MinecartKind::Furnace),
            (0, MinecartKind::Rideable),
        ] {
            let cart = Compound::new()
                .with("id", "Minecart")
                .with("Type", stored_type)
                .with("Pos", doubles([0.5, -60.0, 0.5]))
                .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]));
            assert_eq!(round_trip(&cart).kind, VehicleKind::Minecart(kind));
        }
    }

    #[test]
    fn non_player_passengers_round_trip() {
        let chicken = Compound::new()
            .with("id", "minecraft:chicken")
            .with("Pos", doubles([0.5, -60.0, 0.5]))
            .with("UUID", Tag::IntArray(vec![9, 9, 9, 9]));
        let boat = stored("minecraft:oak_boat").with(
            "Passengers",
            Tag::List(vec![Tag::Compound(chicken.clone())]),
        );
        let vehicle = round_trip(&boat);
        assert_eq!(vehicle.passengers, vec![chicken]);
        // An empty stored list is kept as stored.
        let empty = stored("minecraft:oak_boat").with("Passengers", Tag::List(Vec::new()));
        assert!(round_trip(&empty).passengers.is_empty());
    }

    /// Unmodeled keys, unusual tag types and the legacy hurt keys are kept as stored; the
    /// 26.3 codec reads no hurt values from NBT.
    #[test]
    fn unknown_keys_and_odd_tag_types_are_kept() {
        let cart = stored("minecraft:minecart")
            .with("DisplayOffset", 3_i8)
            .with("Paper.SpawnReason", "COMMAND")
            .with("Bukkit.Author", "plank")
            .with("Damage", 4.5_f32)
            .with("HurtTime", 3_i32)
            .with(
                "leash",
                Compound::new().with("X", 1_i32).with("Y", 2).with("Z", 3),
            );
        let vehicle = round_trip(&cart);
        // A byte is read leniently as the int 3, and left as the byte on write.
        assert_eq!(vehicle.minecart().unwrap().display_offset, Some(3));
        assert_eq!(
            (vehicle.damage, vehicle.hurt_time, vehicle.hurt_dir),
            (0.0, 0, 1)
        );
        assert!(vehicle.raw.contains_key("Damage"));
        assert!(vehicle.raw.contains_key("HurtTime"));
    }

    /// A changed field keeps its stored position, or is inserted in vanilla's order.
    #[test]
    fn changed_fields_are_written_in_vanilla_order() {
        let cart = stored("minecraft:minecart").with("Passengers", Tag::List(Vec::new()));
        let mut vehicle = decode(&cart).unwrap();
        let VehicleData::Minecart(data) = &mut vehicle.data else {
            panic!("a minecart");
        };
        data.display_state = Some(plank_data::blocks::default_state("minecraft:stone").unwrap());
        data.display_offset = Some(4);
        data.flipped_rotation = true;
        let out = encode(&vehicle);
        let keys: Vec<&str> = out.iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            [
                "id",
                "Pos",
                "UUID",
                "DisplayState",
                "DisplayOffset",
                "FlippedRotation",
                "Passengers"
            ]
        );
        assert_eq!(out.int("DisplayOffset"), Some(4));
    }

    #[test]
    fn only_vehicle_types_decode() {
        for id in [
            "minecraft:pig",
            "minecraft:item",
            "minecraft:armor_stand",
            "minecraft:leash_knot",
        ] {
            assert!(decode(&stored(id)).is_none(), "{id}");
        }
        assert!(decode(&Compound::new()).is_none());
    }
}
