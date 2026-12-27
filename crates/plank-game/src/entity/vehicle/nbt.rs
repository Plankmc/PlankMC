//! The vehicle disk codec (M11d SK-V): reads a stored boat or minecart compound into
//! the [`Vehicle`] record and writes it back.
//!
//! Key ownership:
//! * The common entity keys, `Passengers` included, belong to the shared entity codec
//!   in [`crate::entity::nbt`]. The root save writes the passenger graph from
//!   [`EntityBase`] (`passenger_ids` plus the opaque `passengers`) exactly once; this
//!   module never writes `Passengers`.
//! * The kind keys belong to this module.
//! * [`Vehicle::raw`] is a preservation baseline only: an untouched vehicle keeps its
//!   stored bytes (key order, tag types, legacy ids and malformed values included).
//!
//! Reading is lenient, like vanilla's `ValueInput` getters: a missing key takes the
//! default, and any numeric tag type is accepted for a number.
//!
//! Writing puts a modeled key back only when its value changed since the read. A
//! changed key keeps its stored position; a key that becomes present is inserted in
//! vanilla's kind-key order. A changed container is normalized to vanilla's either/or
//! form (a loot table with its nonzero seed, or the item list); an untouched mixed
//! compound stays as stored.

use plank_data::registry::full_name;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::record::{
    BoatData, ContainerData, MinecartData, MinecartKind, Vehicle, VehicleData, VehicleKind,
};
use crate::entity::leash::LeashData;
use crate::entity::nbt::{read_state_tag, state_tag};
use crate::entity::{Entity, EntityBase};

/// The kind keys in vanilla's write order (a container's from `ContainerEntity`, a
/// minecart's display keys from `AbstractMinecart`, `Enabled` from a hopper minecart).
/// `Passengers` is not written here: it is the common codec's, and its rank only marks
/// where vanilla writes it so a newly inserted kind key goes before it.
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
    // The leash is a Leashable key of every entity record (a boat is leashable, a minecart
    // keeps a stray one losslessly), owned by the record's typed field.
    let mut keys = vec!["leash"];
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
    if matches!(kind, VehicleKind::Minecart(MinecartKind::CommandBlock)) {
        // `BaseCommandBlock`'s keys: the record's compound owns them (its save drops
        // untracked output, which the unmodelled keys must not resurrect).
        keys.extend([
            "Command",
            "SuccessCount",
            "TrackOutput",
            "LastOutput",
            "UpdateLastExecution",
            "LastExecution",
        ]);
    }
    keys
}

/// Decodes a stored boat or minecart compound, `None` for any other entity type.
///
/// Only the vehicle type is validated: this record codec reads no common base key (no
/// `Pos`, `UUID`, `Motion` or `Rotation`) and must not be treated as a loadable entity on
/// its own. Dispatch integration goes through the entity loader, which keeps its base
/// checks.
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
            ignition_source: None,
            last_activated: 0,
            on_rails: false,
        }),
    };
    // `BaseCommandBlock.load`: a saved `LastExecution` is discarded while
    // `UpdateLastExecution` is false, so it cannot gate a later activation.
    let mut raw = stored.clone();
    if matches!(kind, VehicleKind::Minecart(MinecartKind::CommandBlock))
        && stored.boolean("UpdateLastExecution") == Some(false)
    {
        raw.remove("LastExecution");
    }
    Some(Vehicle {
        kind,
        damage: 0.0,
        hurt_time: 0,
        hurt_dir: 1,
        data,
        leash: LeashData::from_nbt(stored),
        raw,
    })
}

/// `ContainerEntity.readChestVehicleSaveData`: the loot table and seed, or the item list.
fn decode_container(stored: &Compound) -> ContainerData {
    ContainerData {
        loot_table: stored
            .string("LootTable")
            .map(|name| full_name(name).into_owned()),
        loot_table_seed: stored.long("LootTableSeed").unwrap_or(0),
        items: stored.get("Items").cloned(),
    }
}

/// The stored compound with the modeled keys written back (see the module docs).
pub fn encode(vehicle: &Vehicle) -> Compound {
    debug_assert!(
        matches!(
            (&vehicle.data, vehicle.kind),
            (VehicleData::Boat(_), VehicleKind::Boat { .. })
                | (VehicleData::Minecart(_), VehicleKind::Minecart(_))
        ),
        "vehicle kind and data disagree: {:?} with {:?}",
        vehicle.kind,
        vehicle.data
    );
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
            if matches!(kind, VehicleKind::Minecart(MinecartKind::CommandBlock)) {
                super::command_minecart::write_saved_keys(&mut out);
            }
        }
    }
    // The leash is typed on the record (a holder UUID or a knot block): an unchanged one
    // keeps its stored tag verbatim (extension keys and order included), a changed one is
    // written in place, and a cleared holder removes the key.
    match &vehicle.leash {
        Some(leash) => leash.write_nbt(&mut out),
        None => {
            out.remove("leash");
        }
    }
    out
}

/// The final saved compound of a vehicle at the root save: the vehicle's own keys on
/// the stored baseline, then the single `Passengers` list of the live graph, written
/// through the shared recursive entity codec from [`EntityBase`]'s `passenger_ids` and
/// opaque `passengers`.
///
/// A rider id without a record (a player is never a stored record) is skipped, and a
/// detached rider left in the baseline is not resurrected: the list is rebuilt, not
/// appended to.
pub fn encode_root<'a>(
    base: &EntityBase,
    vehicle: &Vehicle,
    lookup: &dyn Fn(i32) -> Option<&'a Entity>,
) -> Compound {
    let mut out = encode(vehicle);
    out.remove("Passengers");
    if let Some(passengers) =
        crate::entity::nbt::passengers_tag(&base.passenger_ids, &base.passengers, lookup)
    {
        out.insert("Passengers", passengers);
    }
    out
}

// =============================================================================================
// The common-base bridge (what the `EntityKind::Vehicle` dispatch arm will call)
// =============================================================================================

/// Decodes a stored boat or minecart into the shared entity base and the vehicle record:
/// the conversion the `EntityKind::Vehicle` dispatch arm will call.
///
/// The base reads the common keys (`Pos` is required) and leaves the vehicle's own keys
/// to the record ([`modeled_keys`] are not duplicated in [`EntityBase::unknown`]); the
/// record keeps the whole compound, so [`encode`] still writes M10's bytes back. `None`
/// for a legacy id (it has no entity type) or a compound without a valid `id`/`Pos`.
pub fn decode_with_base(stored: &Compound) -> Option<(EntityBase, Vehicle)> {
    let id = stored.string("id")?;
    let type_id = crate::entity::types::type_id(id)?;
    let vehicle = decode(stored)?;
    let base = crate::entity::nbt::decode_common(stored, type_id, &modeled_keys(vehicle.kind))?;
    Some((base, vehicle))
}

/// Writes the live common values of the base back into the record's stored compound, every
/// key of `Entity.saveWithoutId`.
///
/// `EntityBase` is the live authority for the common keys, and a value is written only when
/// it differs from what the loader read. An optional key whose value is unset, false or
/// empty is removed, as `saveWithoutId` leaves it out. `Passengers` is never written here;
/// the shared root save owns it.
///
/// The comparison is against the stored compound decoded as the entity loader reads it
/// (`CommonBaseline`), not against the raw tags: a wrong-length vector, a clamped motion, a
/// normalized rotation or an unreadable UUID stays untouched on a no-op. A key is written in
/// place when the base differs from that baseline, so a meaningful change (including setting
/// a formerly nondefault value back to its default) is saved.
#[allow(clippy::float_cmp, reason = "the loader's exact value comparison")]
pub fn write_bridged_common_keys(vehicle: &mut Vehicle, base: &EntityBase) {
    let baseline = CommonBaseline::of(&vehicle.raw);
    if baseline.pos != base.pos {
        vehicle
            .raw
            .insert("Pos", vector_tag([base.pos.x, base.pos.y, base.pos.z]));
    }
    if baseline.motion != base.motion {
        vehicle.raw.insert(
            "Motion",
            vector_tag([base.motion.x, base.motion.y, base.motion.z]),
        );
    }
    if baseline.rotation != (base.yaw, base.pitch) {
        vehicle.raw.insert(
            "Rotation",
            Tag::List(vec![
                Tag::Float(pos_zero_f(base.yaw)),
                Tag::Float(pos_zero_f(base.pitch)),
            ]),
        );
    }
    if baseline.fall_distance != base.fall_distance {
        vehicle
            .raw
            .insert("fall_distance", Tag::Double(pos_zero(base.fall_distance)));
    }
    if baseline.fire != base.remaining_fire_ticks {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (short) cast")]
        vehicle
            .raw
            .insert("Fire", Tag::Short(base.remaining_fire_ticks as i16));
    }
    if baseline.air != base.air {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (short) cast")]
        vehicle.raw.insert("Air", Tag::Short(base.air as i16));
    }
    if baseline.on_ground != base.on_ground {
        vehicle
            .raw
            .insert("OnGround", Tag::Byte(i8::from(base.on_ground)));
    }
    if baseline.portal_cooldown != base.portal_cooldown {
        vehicle
            .raw
            .insert("PortalCooldown", Tag::Int(base.portal_cooldown));
    }
    if baseline.invulnerable_time != base.invulnerable_time {
        if base.invulnerable_time > 0 {
            vehicle
                .raw
                .insert("invulnerable_time", Tag::Int(base.invulnerable_time));
        } else {
            vehicle.raw.remove("invulnerable_time");
        }
    }
    if baseline.uuid != base.uuid {
        vehicle
            .raw
            .insert("UUID", crate::entity::item::uuid_tag(base.uuid));
    }
    write_bridged_optional_keys(&mut vehicle.raw, base);
}

/// The keys commands, items and the world set on any entity: the name, the flags, the frozen
/// ticks, the tags and the custom data.
fn write_bridged_optional_keys(raw: &mut Compound, base: &EntityBase) {
    let invulnerable = raw.boolean("Invulnerable").unwrap_or(false);
    if invulnerable != base.invulnerable {
        raw.insert("Invulnerable", base.invulnerable);
    }
    if raw.get("CustomName") != base.custom_name.as_ref() {
        match &base.custom_name {
            Some(name) => {
                raw.insert("CustomName", name.clone());
            }
            None => {
                raw.remove("CustomName");
            }
        }
    }
    for (key, value) in [
        ("CustomNameVisible", base.custom_name_visible),
        ("Silent", base.silent),
        ("NoGravity", base.no_gravity),
        ("Glowing", base.glowing),
        ("HasVisualFire", base.has_visual_fire),
    ] {
        if raw.boolean(key).unwrap_or(false) != value {
            if value {
                raw.insert(key, true);
            } else {
                raw.remove(key);
            }
        }
    }
    if raw.int("TicksFrozen").unwrap_or(0) != base.ticks_frozen {
        if base.ticks_frozen > 0 {
            raw.insert("TicksFrozen", base.ticks_frozen);
        } else {
            raw.remove("TicksFrozen");
        }
    }
    let stored_tags = raw
        .list("Tags")
        .into_iter()
        .flatten()
        .filter_map(Tag::as_str);
    if !stored_tags.eq(base.tags.iter().map(String::as_str)) {
        if base.tags.is_empty() {
            raw.remove("Tags");
        } else {
            raw.insert(
                "Tags",
                Tag::List(base.tags.iter().cloned().map(Tag::String).collect()),
            );
        }
    }
    let stored_data = raw.compound("data").filter(|data| !data.is_empty());
    if stored_data != base.custom_data.as_ref() {
        match &base.custom_data {
            Some(data) if !data.is_empty() => {
                raw.insert("data", data.clone());
            }
            _ => {
                raw.remove("data");
            }
        }
    }
}

/// `Entity.load`'s motion clamp.
const MAX_LOADED_MOTION: f64 = 10.0;

/// The common values as the entity loader reads them from a stored compound: the baseline a
/// write compares against, so a stored form the loader normalizes is not mistaken for a
/// change.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CommonBaseline {
    /// `Pos`.
    pos: Vec3,
    /// `Motion`, clamped like the loader.
    motion: Vec3,
    /// `Rotation`: yaw wrapped by `% 360` as `Entity.load`'s `setRot` does, pitch wrapped and clamped to ±90.
    rotation: (f32, f32),
    /// `fall_distance`, 0 when absent.
    fall_distance: f64,
    /// `Fire`, 0 when absent.
    fire: i32,
    /// `Air`, the loader's 300 when absent.
    air: i32,
    /// `OnGround`, false when absent.
    on_ground: bool,
    /// `PortalCooldown`, 0 when absent.
    portal_cooldown: i32,
    /// `invulnerable_time`, 0 when absent.
    invulnerable_time: i32,
    /// `UUID`, when it is four ints.
    uuid: u128,
}

impl CommonBaseline {
    /// Reads the values exactly as `entity::nbt`'s common decode does;
    /// `baseline_matches_the_common_decode` keeps the two in step.
    fn of(stored: &Compound) -> Self {
        let motion = stored_vec3(stored, "Motion").map_or_else(Vec3::default, |motion| {
            let clamp = |v: f64| if v.abs() > MAX_LOADED_MOTION { 0.0 } else { v };
            Vec3::new(clamp(motion.x), clamp(motion.y), clamp(motion.z))
        });
        Self {
            pos: stored_vec3(stored, "Pos").unwrap_or_default(),
            motion,
            rotation: stored_rotation(stored).unwrap_or((0.0, 0.0)),
            fall_distance: stored.double("fall_distance").unwrap_or(0.0),
            fire: i32::from(stored.short("Fire").unwrap_or(0)),
            air: stored.short("Air").map_or(300, i32::from),
            on_ground: stored.boolean("OnGround").unwrap_or(false),
            portal_cooldown: stored.int("PortalCooldown").unwrap_or(0),
            invulnerable_time: stored.int("invulnerable_time").unwrap_or(0),
            uuid: stored_uuid(stored).unwrap_or(0),
        }
    }
}

/// `Vec3.CODEC` over a numeric collection: exactly three finite components.
fn stored_vec3(stored: &Compound, key: &str) -> Option<Vec3> {
    match stored.numbers(key)?.as_slice() {
        [x, y, z] if x.is_finite() && y.is_finite() && z.is_finite() => Some(Vec3::new(*x, *y, *z)),
        _ => None,
    }
}

/// `Vec2.CODEC` for the rotation, normalized as `Entity.load` does.
#[allow(clippy::cast_possible_truncation, reason = "floats on disk")]
fn stored_rotation(stored: &Compound) -> Option<(f32, f32)> {
    match stored.numbers("Rotation")?.as_slice() {
        [yaw, pitch] => {
            let (yaw, pitch) = (*yaw as f32, *pitch as f32);
            Some((
                if yaw.is_finite() { yaw % 360.0 } else { 0.0 },
                if pitch.is_finite() {
                    (pitch % 360.0).clamp(-90.0, 90.0)
                } else {
                    0.0
                },
            ))
        }
        _ => None,
    }
}

/// `UUIDUtil.CODEC`: four ints, most significant first.
fn stored_uuid(stored: &Compound) -> Option<u128> {
    match stored.int_array("UUID")? {
        parts @ [_, _, _, _] => Some(uuid_of(parts)),
        _ => None,
    }
}

/// Three doubles, a zero of either sign written as the shared positive tag.
fn vector_tag(v: [f64; 3]) -> Tag {
    Tag::List(v.map(|c| Tag::Double(pos_zero(c))).to_vec())
}

/// A UUID from its four big-endian ints (`UUIDUtil.uuidFromIntArray`).
fn uuid_of(parts: &[i32]) -> u128 {
    parts.iter().fold(0_u128, |acc, part| {
        (acc << 32) | u128::from(part.cast_unsigned())
    })
}

/// `DoubleTag.valueOf`: a zero of either sign is the shared positive tag.
#[allow(clippy::float_cmp, reason = "Java's == 0.0, true for both zeros")]
fn pos_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

/// `FloatTag.valueOf`: the same for floats.
#[allow(clippy::float_cmp, reason = "Java's == 0.0f, true for both zeros")]
fn pos_zero_f(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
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

/// `ContainerEntity.addChestVehicleSaveData`: a loot table with its nonzero seed, or the
/// item list (empty when there are no items), never both.
///
/// A stored compound that mixes both forms, or keeps a seed without a table, is preserved
/// exactly while the record is untouched; any change to the container normalizes it to
/// vanilla's either/or form.
fn write_container(out: &mut Compound, container: &ContainerData) {
    let untouched = out.string("LootTable") == container.loot_table.as_deref()
        && out.long("LootTableSeed").unwrap_or(0) == container.loot_table_seed
        && out.get("Items") == container.items.as_ref();
    if untouched {
        return;
    }
    if let Some(name) = &container.loot_table {
        put_modeled(out, "LootTable", Tag::String(name.clone()));
        if container.loot_table_seed != 0 {
            put_modeled(out, "LootTableSeed", Tag::Long(container.loot_table_seed));
        } else {
            out.remove("LootTableSeed");
        }
        out.remove("Items");
    } else {
        out.remove("LootTable");
        out.remove("LootTableSeed");
        let items = container.items.clone().unwrap_or(Tag::List(Vec::new()));
        put_modeled(out, "Items", items);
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

    /// Decodes, re-encodes and checks the bytes are unchanged; returns the record. A
    /// command cart is the exception: `BaseCommandBlock.save` always writes its keys, so
    /// a minimal stored cart gains the load defaults on save.
    fn round_trip(stored: &Compound) -> Vehicle {
        let vehicle = decode(stored).expect("a vehicle");
        let encoded = encode(&vehicle);
        let mut expected = stored.clone();
        if stored.string("id") == Some("minecraft:command_block_minecart") {
            expected.insert("Command", Tag::String(String::new()));
            expected.insert("SuccessCount", Tag::Int(0));
            expected.insert("TrackOutput", Tag::Byte(1));
            expected.insert("UpdateLastExecution", Tag::Byte(1));
        }
        assert_eq!(bytes(&encoded), bytes(&expected), "{stored:?}");
        vehicle
    }

    fn minecart_mut(vehicle: &mut Vehicle) -> &mut MinecartData {
        let VehicleData::Minecart(data) = &mut vehicle.data else {
            panic!("a minecart");
        };
        data
    }

    fn container_mut(vehicle: &mut Vehicle) -> &mut ContainerData {
        match &mut vehicle.data {
            VehicleData::Boat(data) => data.container.as_mut().expect("a boat container"),
            VehicleData::Minecart(data) => data.container.as_mut().expect("a minecart container"),
        }
    }

    // =========================================================================================
    // M10 stored shapes, re-created from `static_entity/tests.rs` and
    // `static_view/tests.rs` (a cross-crate fixture cannot be shared, so they are written
    // out again here on purpose)
    // =========================================================================================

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

        // A plain boat's stored item list is not a container: it stays unmodeled.
        let plain = stored("minecraft:oak_boat").with("Items", Tag::List(Vec::new()));
        assert_eq!(round_trip(&plain).boat().unwrap().container, None);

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

        // A compound DisplayState is ignored on read (Paper ignores it) and kept, next to
        // a numeric offset that is read.
        let ignored = stored("minecraft:minecart")
            .with(
                "DisplayState",
                Compound::new().with("Name", "minecraft:stone"),
            )
            .with("DisplayOffset", 3_i32);
        let vehicle = round_trip(&ignored);
        assert_eq!(vehicle.minecart().unwrap().display_state, None);
        assert_eq!(vehicle.minecart().unwrap().display_offset, Some(3));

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
            (7, MinecartKind::Rideable),
            (-1, MinecartKind::Rideable),
        ] {
            let cart = Compound::new()
                .with("id", "Minecart")
                .with("Type", stored_type)
                .with("Pos", doubles([0.5, -60.0, 0.5]))
                .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]));
            assert_eq!(round_trip(&cart).kind, VehicleKind::Minecart(kind));
        }
    }

    /// `Passengers` belongs to `EntityBase` and the shared root save: the vehicle codec
    /// keeps a stored list untouched (valid, empty and malformed) and never writes one.
    #[test]
    fn passengers_stay_with_the_common_codec() {
        let chicken = Compound::new()
            .with("id", "minecraft:chicken")
            .with("Pos", doubles([0.5, -60.0, 0.5]))
            .with("UUID", Tag::IntArray(vec![9, 9, 9, 9]));
        for list in [
            Tag::List(vec![Tag::Compound(chicken)]),
            Tag::List(Vec::new()),
            Tag::List(vec![Tag::Int(1)]),
        ] {
            let stored = stored("minecraft:oak_boat").with("Passengers", list);
            let vehicle = round_trip(&stored);
            assert_eq!(vehicle.raw.get("Passengers"), stored.get("Passengers"));
        }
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

    // =========================================================================================
    // New SK-V fixtures: full Paper-style compounds and transitions
    // =========================================================================================

    /// A full Paper-style saved boat (common keys, a leash, a passenger, Paper keys) is
    /// kept byte for byte: this codec models no common key.
    #[test]
    fn full_paper_saved_boat_round_trips() {
        let passenger = Compound::new()
            .with("id", "minecraft:chicken")
            .with("Pos", doubles([0.5, -60.0, 0.5]))
            .with("UUID", Tag::IntArray(vec![9, 9, 9, 9]));
        let boat = Compound::new()
            .with("id", "minecraft:oak_boat")
            .with("Pos", doubles([0.5, -59.0, 0.5]))
            .with("Motion", doubles([0.0, -0.1, 0.0]))
            .with(
                "Rotation",
                Tag::List(vec![Tag::Float(90.0), Tag::Float(0.0)]),
            )
            .with("fall_distance", 0.0_f64)
            .with("Fire", -1_i16)
            .with("Air", 300_i16)
            .with("OnGround", true)
            .with("Invulnerable", false)
            .with("PortalCooldown", 0)
            .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
            .with("Passengers", Tag::List(vec![Tag::Compound(passenger)]))
            .with(
                "leash",
                Compound::new().with("UUID", Tag::IntArray(vec![5, 6, 7, 8])),
            )
            .with("Paper.SpawnReason", "COMMAND");
        let vehicle = round_trip(&boat);
        assert_eq!(vehicle.id(), Some("minecraft:oak_boat"));
        assert!(vehicle.raw.list("Passengers").is_some());
        assert!(vehicle.raw.contains_key("leash"));
    }

    /// A field cleared to `None` removes its key in place and leaves every other stored
    /// key alone.
    #[test]
    fn clearing_display_state_and_offset() {
        let cart = stored("minecraft:minecart")
            .with("DisplayState", "minecraft:stone")
            .with("DisplayOffset", 3_i32)
            .with("Paper.SpawnReason", "COMMAND");
        let mut vehicle = decode(&cart).unwrap();
        let data = minecart_mut(&mut vehicle);
        data.display_state = None;
        data.display_offset = None;
        let out = encode(&vehicle);
        assert!(!out.contains_key("DisplayState"));
        assert!(!out.contains_key("DisplayOffset"));
        assert_eq!(out.string("Paper.SpawnReason"), Some("COMMAND"));
        let keys: Vec<&str> = out.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["id", "Pos", "UUID", "Paper.SpawnReason"]);

        // A DisplayState the codec cannot read is untouched when the field stays None.
        let ignored = stored("minecraft:minecart").with(
            "DisplayState",
            Compound::new().with("Name", "minecraft:stone"),
        );
        let mut vehicle = decode(&ignored).unwrap();
        minecart_mut(&mut vehicle).display_offset = Some(2);
        let out = encode(&vehicle);
        assert_eq!(out.get("DisplayState"), ignored.get("DisplayState"));
    }

    /// Changing or clearing a container normalizes it to vanilla's either/or form: a loot
    /// table with its nonzero seed, or the item list. An untouched mixed or seed-only
    /// compound stays exactly as stored.
    #[test]
    fn container_transitions_follow_the_loot_table_rule() {
        let table = "minecraft:chests/abandoned_mineshaft";
        let hopper = stored("minecraft:hopper_minecart")
            .with("LootTable", table)
            .with("LootTableSeed", 42_i64);

        // A seed change with a table: the table stays, the seed follows.
        let mut vehicle = decode(&hopper).unwrap();
        container_mut(&mut vehicle).loot_table_seed = 7;
        let out = encode(&vehicle);
        assert_eq!(out.string("LootTable"), Some(table));
        assert_eq!(out.long("LootTableSeed"), Some(7));

        // Clearing the table removes the seed too and writes the item list (empty when
        // the record holds none): vanilla never leaves a seed without a table.
        let mut vehicle = decode(&hopper).unwrap();
        container_mut(&mut vehicle).loot_table = None;
        let out = encode(&vehicle);
        assert!(!out.contains_key("LootTable"), "{out:?}");
        assert!(!out.contains_key("LootTableSeed"), "{out:?}");
        assert_eq!(out.get("Items"), Some(&Tag::List(Vec::new())), "{out:?}");

        // Setting a table removes the item list and writes the seed only when nonzero.
        let items = Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("Slot", 0_i8)
                .with("id", "minecraft:diamond")
                .with("count", 1_i32),
        )]);
        let chest = stored("minecraft:chest_minecart").with("Items", items.clone());
        let mut vehicle = decode(&chest).unwrap();
        let container = container_mut(&mut vehicle);
        container.loot_table = Some(table.to_owned());
        container.loot_table_seed = 0;
        let out = encode(&vehicle);
        assert_eq!(out.string("LootTable"), Some(table));
        assert!(!out.contains_key("LootTableSeed"));
        assert!(!out.contains_key("Items"));

        // A changed item list is written in place, with no table.
        let new_items = Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("Slot", 1_i8)
                .with("id", "minecraft:emerald")
                .with("count", 2_i32),
        )]);
        let mut vehicle = decode(&chest).unwrap();
        container_mut(&mut vehicle).items = Some(new_items.clone());
        let out = encode(&vehicle);
        assert_eq!(out.get("Items"), Some(&new_items));
        assert!(!out.contains_key("LootTable"));

        // Untouched mixed and seed-only forms are preserved exactly.
        round_trip(
            &stored("minecraft:chest_minecart")
                .with("LootTable", table)
                .with("LootTableSeed", 5_i64)
                .with("Items", items),
        );
        round_trip(&stored("minecraft:chest_minecart").with("LootTableSeed", 9_i64));
    }

    #[test]
    fn enabled_transition_on_a_hopper() {
        let hopper = stored("minecraft:hopper_minecart").with("Enabled", true);
        let mut vehicle = decode(&hopper).unwrap();
        assert!(vehicle.minecart().unwrap().enabled);
        minecart_mut(&mut vehicle).enabled = false;
        let out = encode(&vehicle);
        assert_eq!(out.boolean("Enabled"), Some(false));
        let keys: Vec<&str> = out.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["id", "Pos", "UUID", "Enabled"]);

        let mut vehicle =
            decode(&stored("minecraft:hopper_minecart").with("Enabled", false)).unwrap();
        minecart_mut(&mut vehicle).enabled = true;
        assert_eq!(encode(&vehicle).boolean("Enabled"), Some(true));
    }

    #[test]
    fn record_accessors_and_modeled_keys() {
        let boat = decode(&stored("minecraft:oak_chest_boat")).unwrap();
        assert_eq!(boat.id(), Some("minecraft:oak_chest_boat"));
        assert!(boat.boat().is_some());
        assert!(boat.minecart().is_none());
        assert_eq!(boat.container_size(), Some(27));
        let cart = decode(&stored("minecraft:tnt_minecart")).unwrap();
        assert!(cart.boat().is_none());
        assert!(cart.minecart().is_some());
        assert_eq!(cart.container_size(), None);

        for wood in [
            BoatWood::Acacia,
            BoatWood::Bamboo,
            BoatWood::Birch,
            BoatWood::Cherry,
            BoatWood::DarkOak,
            BoatWood::Jungle,
            BoatWood::Mangrove,
            BoatWood::Oak,
            BoatWood::PaleOak,
            BoatWood::Poplar,
            BoatWood::Spruce,
        ] {
            assert_eq!(BoatWood::from_name(wood.name()), Some(wood), "{wood:?}");
        }

        assert_eq!(
            modeled_keys(VehicleKind::Boat {
                wood: BoatWood::Oak,
                chest: false
            }),
            ["leash"]
        );
        assert_eq!(
            modeled_keys(VehicleKind::Boat {
                wood: BoatWood::Oak,
                chest: true
            }),
            ["leash", "LootTable", "LootTableSeed", "Items"]
        );
        assert_eq!(
            modeled_keys(VehicleKind::Minecart(MinecartKind::Hopper)),
            [
                "leash",
                "DisplayState",
                "DisplayOffset",
                "FlippedRotation",
                "HasTicked",
                "LootTable",
                "LootTableSeed",
                "Items",
                "Enabled"
            ]
        );
    }

    // =========================================================================================
    // The common-base bridge
    // =========================================================================================

    fn uuid_of(parts: [i32; 4]) -> u128 {
        parts.into_iter().fold(0_u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })
    }

    /// The bridge reads the common base (with its synched flags) next to the vehicle
    /// record; the record's own keys are not duplicated in the base's unknown set.
    #[test]
    fn base_and_record_load_together() {
        let passenger = Compound::new().with("id", "minecraft:chicken");
        let stored = Compound::new()
            .with("id", "minecraft:oak_chest_boat")
            .with("Pos", doubles([0.5, -59.0, 0.5]))
            .with("Motion", doubles([0.0, -0.1, 0.0]))
            .with(
                "Rotation",
                Tag::List(vec![Tag::Float(90.0), Tag::Float(0.0)]),
            )
            .with("Air", 200_i16)
            .with("Silent", true)
            .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
            .with("Items", Tag::List(Vec::new()))
            .with("Passengers", Tag::List(vec![Tag::Compound(passenger)]))
            .with("Paper.SpawnReason", "COMMAND");
        let (base, vehicle) = decode_with_base(&stored).expect("a vehicle");
        assert_eq!(base.uuid, uuid_of([1, 2, 3, 4]));
        assert_eq!(base.pos, Vec3::new(0.5, -59.0, 0.5));
        assert_eq!(base.motion, Vec3::new(0.0, -0.1, 0.0));
        assert_eq!((base.yaw, base.pitch), (90.0, 0.0));
        assert_eq!(base.air, 200);
        assert!(base.silent);
        assert_eq!(base.passengers.len(), 1);
        assert_eq!(
            vehicle.kind,
            VehicleKind::Boat {
                wood: BoatWood::Oak,
                chest: true
            }
        );
        // The record owns the vehicle keys; the base owns the rest.
        assert!(!base.unknown.contains_key("Items"));
        assert!(base.unknown.contains_key("Paper.SpawnReason"));
        assert_eq!(bytes(&encode(&vehicle)), bytes(&stored));
    }

    /// An untouched base writes nothing: the stored tag types and order survive.
    #[test]
    fn base_write_keeps_untouched_bytes() {
        let stored = stored("minecraft:minecart")
            .with("Motion", doubles([0.0, -0.1, 0.0]))
            .with(
                "Rotation",
                Tag::List(vec![Tag::Float(90.0), Tag::Float(0.0)]),
            );
        let (base, mut vehicle) = decode_with_base(&stored).expect("a vehicle");
        write_bridged_common_keys(&mut vehicle, &base);
        assert_eq!(bytes(&vehicle.raw), bytes(&stored));
    }

    /// A changed base rewrites only the four common keys, in place.
    #[test]
    fn base_write_updates_changed_common_keys_in_place() {
        let stored = stored("minecraft:oak_boat")
            .with("Motion", doubles([0.0, 0.0, 0.0]))
            .with(
                "Rotation",
                Tag::List(vec![Tag::Float(0.0), Tag::Float(0.0)]),
            )
            .with("Paper.SpawnReason", "COMMAND");
        let (mut base, mut vehicle) = decode_with_base(&stored).expect("a vehicle");
        base.pos = Vec3::new(1.25, -58.0, 2.5);
        base.motion = Vec3::new(0.1, 0.2, -0.3);
        base.yaw = 45.0;
        base.pitch = -10.0;
        base.uuid = uuid_of([9, 8, 7, 6]);
        write_bridged_common_keys(&mut vehicle, &base);
        assert_eq!(vehicle.raw.numbers("Pos"), Some(vec![1.25, -58.0, 2.5]));
        assert_eq!(vehicle.raw.numbers("Motion"), Some(vec![0.1, 0.2, -0.3]));
        assert_eq!(vehicle.raw.numbers("Rotation"), Some(vec![45.0, -10.0]));
        assert_eq!(vehicle.raw.int_array("UUID"), Some(&[9, 8, 7, 6][..]));
        // The keys were replaced in place; the unknown key is untouched.
        let keys: Vec<&str> = vehicle.raw.iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            [
                "id",
                "Pos",
                "UUID",
                "Motion",
                "Rotation",
                "Paper.SpawnReason"
            ]
        );
        assert_eq!(vehicle.raw.string("Paper.SpawnReason"), Some("COMMAND"));
    }

    /// A stored form the base cannot read is left alone while the base is default.
    #[test]
    fn base_write_keeps_unreadable_values() {
        let stored = stored("minecraft:oak_boat")
            .with("Motion", "not a vector")
            .with("Rotation", Tag::String("none".into()));
        let (base, mut vehicle) = decode_with_base(&stored).expect("a vehicle");
        assert_eq!(base.motion, Vec3::new(0.0, 0.0, 0.0));
        write_bridged_common_keys(&mut vehicle, &base);
        assert_eq!(
            vehicle.raw.get("Motion"),
            Some(&Tag::String("not a vector".into()))
        );
        assert_eq!(
            vehicle.raw.get("Rotation"),
            Some(&Tag::String("none".into()))
        );
    }

    /// A noncanonical stored form that reads as the base is not normalized.
    #[test]
    fn base_write_keeps_a_noncanonical_pos_type() {
        let stored = stored("minecraft:oak_boat").with("Pos", Tag::IntArray(vec![0, -60, 0]));
        let (base, mut vehicle) = decode_with_base(&stored).expect("a vehicle");
        assert_eq!(base.pos, Vec3::new(0.0, -60.0, 0.0));
        write_bridged_common_keys(&mut vehicle, &base);
        assert_eq!(
            vehicle.raw.get("Pos"),
            Some(&Tag::IntArray(vec![0, -60, 0]))
        );
    }

    /// The bridge needs a modern entity type and a valid `Pos`; the record codec alone
    /// reads neither.
    #[test]
    fn decode_with_base_needs_a_modern_type_and_pos() {
        let legacy = Compound::new()
            .with("id", "minecraft:boat")
            .with("Type", "spruce")
            .with("Pos", doubles([0.5, -60.0, 0.5]));
        assert!(decode(&legacy).is_some());
        assert!(decode_with_base(&legacy).is_none());
        let mut no_pos = stored("minecraft:oak_boat");
        assert!(no_pos.remove("Pos").is_some());
        assert!(decode(&no_pos).is_some());
        assert!(decode_with_base(&no_pos).is_none());
    }

    /// The write baseline agrees with the common decode it mirrors (the guard against
    /// the two drifting apart).
    #[test]
    #[allow(clippy::float_cmp, reason = "the loader's exact values")]
    fn baseline_matches_the_common_decode() {
        let cases = [
            stored("minecraft:oak_boat"),
            stored("minecraft:minecart").with("Motion", doubles([20.0, -0.1, 0.0])),
            stored("minecraft:oak_boat")
                .with("UUID", Tag::IntArray(vec![1, 2, 3]))
                .with("Pos", Tag::IntArray(vec![0, -60, 0])),
            stored("minecraft:oak_boat").with(
                "Rotation",
                Tag::List(vec![Tag::Float(f32::NAN), Tag::Float(180.0)]),
            ),
        ];
        for compound in cases {
            let (base, _) = decode_with_base(&compound).expect("a vehicle");
            let baseline = CommonBaseline::of(&compound);
            assert_eq!(baseline.pos, base.pos, "{compound:?}");
            assert_eq!(baseline.motion, base.motion, "{compound:?}");
            assert_eq!(baseline.rotation, (base.yaw, base.pitch), "{compound:?}");
            assert_eq!(baseline.uuid, base.uuid, "{compound:?}");
        }
    }

    /// A stored value the loader normalizes (clamped motion, wrapped and clamped pitch,
    /// a wrong length, an invalid UUID) is not rewritten on a no-op.
    #[test]
    fn base_write_keeps_normalized_stored_values() {
        let cart = stored("minecraft:minecart")
            .with("Motion", doubles([20.0, 0.0, 0.0]))
            .with(
                "Rotation",
                Tag::List(vec![Tag::Float(10.0), Tag::Float(180.0)]),
            )
            .with("UUID", Tag::IntArray(vec![1, 2, 3]));
        let (base, mut vehicle) = decode_with_base(&cart).expect("a vehicle");
        assert_eq!(base.motion, Vec3::new(0.0, 0.0, 0.0));
        assert_eq!(base.pitch, 90.0);
        assert_eq!(base.uuid, 0);
        write_bridged_common_keys(&mut vehicle, &base);
        assert_eq!(bytes(&vehicle.raw), bytes(&cart));

        // Wrong lengths read as the default and stay as stored too.
        let stored = stored("minecraft:oak_boat")
            .with("Motion", Tag::List(vec![Tag::Double(0.0)]))
            .with("Rotation", Tag::List(vec![Tag::Float(0.0)]));
        let (base, mut vehicle) = decode_with_base(&stored).expect("a vehicle");
        write_bridged_common_keys(&mut vehicle, &base);
        assert_eq!(bytes(&vehicle.raw), bytes(&stored));
    }

    /// A base change away from a readable stored value still writes, even to the default.
    #[test]
    fn base_write_still_writes_meaningful_changes() {
        let stored = stored("minecraft:oak_boat")
            .with("Motion", doubles([0.5, 0.0, 0.0]))
            .with(
                "Rotation",
                Tag::List(vec![Tag::Float(0.0), Tag::Float(45.0)]),
            );
        let (mut base, mut vehicle) = decode_with_base(&stored).expect("a vehicle");
        base.motion = Vec3::new(0.0, 0.0, 0.0);
        base.pitch = 0.0;
        base.uuid = 0;
        write_bridged_common_keys(&mut vehicle, &base);
        assert_eq!(vehicle.raw.numbers("Motion"), Some(vec![0.0, 0.0, 0.0]));
        assert_eq!(vehicle.raw.numbers("Rotation"), Some(vec![0.0, 0.0]));
        assert_eq!(vehicle.raw.int_array("UUID"), Some(&[0, 0, 0, 0][..]));
    }

    /// An unreadable stored value is written when the base carries a real value.
    #[test]
    fn base_write_writes_when_unreadable_and_base_is_set() {
        let stored = stored("minecraft:oak_boat").with("Motion", "not a vector");
        let (mut base, mut vehicle) = decode_with_base(&stored).expect("a vehicle");
        base.motion = Vec3::new(0.1, 0.2, 0.3);
        write_bridged_common_keys(&mut vehicle, &base);
        assert_eq!(vehicle.raw.numbers("Motion"), Some(vec![0.1, 0.2, 0.3]));
    }

    /// The root-save form writes Passengers exactly once from the live graph: stored
    /// records in id order, then opaque passengers; a player id is skipped and a
    /// detached rider in the baseline is not resurrected.
    #[test]
    fn root_save_writes_the_live_passenger_graph_once() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let item = Compound::new()
            .with("id", "minecraft:item")
            .with("Pos", doubles([0.0, 64.0, 0.0]))
            .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
            .with(
                "Item",
                Compound::new()
                    .with("id", "minecraft:diamond")
                    .with("count", 1_i32),
            );
        let crate::entity::nbt::Decoded::Record(mut item) = crate::entity::nbt::decode(&item)
        else {
            panic!("an item decodes");
        };
        item.base.id = 7;
        let opaque = Compound::new().with("id", "minecraft:mannequin");
        let mut base = EntityBase::new(0, 0, 0, Vec3::default(), 0.0, 0.0);
        base.passenger_ids = vec![7, 99]; // 99 is a player: no stored record
        base.passengers = vec![opaque.clone()];
        let stored = stored("minecraft:oak_boat").with(
            "Passengers",
            Tag::List(vec![
                Tag::Compound(Compound::new().with("id", "minecraft:detached")),
                Tag::Compound(opaque.clone()),
            ]),
        );
        let vehicle = decode(&stored).unwrap();
        let lookup = |id: i32| (id == 7).then_some(&*item);
        let out = encode_root(&base, &vehicle, &lookup);
        let list = out.list("Passengers").expect("a passenger list");
        assert_eq!(list.len(), 2);
        assert_eq!(
            list[0],
            Tag::Compound(crate::entity::nbt::encode(&item).unwrap())
        );
        assert_eq!(list[1], Tag::Compound(opaque));
    }

    /// With no live change, the root-save form keeps a canonical stored list's bytes.
    #[test]
    fn root_save_keeps_unchanged_storage() {
        let opaque = Compound::new().with("id", "minecraft:mannequin");
        let stored = stored("minecraft:oak_boat")
            .with("Passengers", Tag::List(vec![Tag::Compound(opaque.clone())]));
        let (base, vehicle) = decode_with_base(&stored).unwrap();
        assert_eq!(base.passengers, vec![opaque]);
        let out = encode_root(&base, &vehicle, &|_| None);
        assert_eq!(bytes(&out), bytes(&stored));
    }
}
