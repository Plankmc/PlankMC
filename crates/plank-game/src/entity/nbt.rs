//! The entity disk codecs (M10 design D9): each simulated kind encodes vanilla's key set in
//! vanilla's order (the common keys of EN §1.2, then the kind's keys) and keeps the unknown
//! keys of a loaded entity; static kinds and every unknown type stay opaque compounds in disk
//! order, written back byte for byte unless changed. Types that never serialise (players,
//! lightning) are never saved.
//!
//! Common keys (`Entity.saveWithoutId`, in order): `id`, `Pos`, `Motion`, `Rotation`,
//! `fall_distance` (double), `Fire` (short), `Air` (short), `OnGround`, `Invulnerable`,
//! `PortalCooldown`, `invulnerable_time` (only when positive), `UUID`, then only when set:
//! `CustomName`, `CustomNameVisible`, `Silent`, `NoGravity`, `Glowing`, `TicksFrozen`,
//! `HasVisualFire`, `Tags`, `data`; then the kind's keys and `Passengers`. Keys Plank does not
//! own (Paper's `Paper.*`, `Bukkit.*`, `Spigot.ticksLived`, `WorldUUIDLeast`/`Most`, ...) are
//! kept in [`super::EntityBase::unknown`] and written after them (Paper writes keys in hash
//! order; suites compare saved keys as sets).
//!
//! Kind keys (`addAdditionalSaveData`): items `Health`, `Age`, `PickupDelay`, `Thrower`,
//! `Owner`, `Item`; orbs `Health`, `Age`, `Value` (an int, Paper), `Count`; falling blocks
//! `BlockState`, `Time`, `DropItem`, `HurtEntities`, `FallHurtAmount`, `FallHurtMax`,
//! `TileEntityData`, `CancelDrop`; primed TNT `fuse` (short), `block_state`,
//! `explosion_power` (only when not 4), `owner`. In 26.3 the falling block's `BlockState` and
//! the TNT's `block_state` are **block state strings** (D9 amendment after S7 and S8:
//! `"minecraft:red_sand"`, `"minecraft:tnt"`): Plank writes the block name followed by the
//! properties that differ from the block's default state in brackets
//! (`"minecraft:anvil[facing=east]"`) and reads names with any properties leniently; any other
//! tag (Paper ignores a `{Name: …}` compound) reads as the kind's default block.

use plank_data::blocks::{block, block_of_state, default_state};
use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::falling_block::FallingBlockEntity;
use super::item::{ItemEntity, uuid_tag};
use super::orb::ExperienceOrb;
use super::tnt::{DEFAULT_EXPLOSION_POWER, DEFAULT_FUSE, PrimedTnt};
use super::{Entity, EntityBase, EntityKind, static_entity, types};

/// What a stored entity compound decodes into.
#[derive(Debug, Clone, PartialEq)]
pub enum Decoded {
    /// A record of the store (its id is assigned by the caller).
    Record(Box<Entity>),
    /// Kept as stored and written back unchanged (D9).
    Opaque(Compound),
}

/// The common keys Plank owns, in vanilla's order.
const COMMON_KEYS: &[&str] = &[
    "id",
    "Pos",
    "Motion",
    "Rotation",
    "fall_distance",
    "Fire",
    "Air",
    "OnGround",
    "Invulnerable",
    "PortalCooldown",
    "invulnerable_time",
    "UUID",
    "CustomName",
    "CustomNameVisible",
    "Silent",
    "NoGravity",
    "Glowing",
    "TicksFrozen",
    "HasVisualFire",
    "Tags",
    "data",
    "Passengers",
];
const ITEM_KEYS: &[&str] = &["Health", "Age", "PickupDelay", "Thrower", "Owner", "Item"];
const ORB_KEYS: &[&str] = &["Health", "Age", "Value", "Count"];
const FALLING_KEYS: &[&str] = &[
    "BlockState",
    "Time",
    "DropItem",
    "HurtEntities",
    "FallHurtAmount",
    "FallHurtMax",
    "TileEntityData",
    "CancelDrop",
];
const TNT_KEYS: &[&str] = &["fuse", "block_state", "explosion_power", "owner"];

/// `Entity.MAX_MOTION`-style guard of `Entity.load`: motion components beyond 10 read as 0.
const MAX_LOADED_MOTION: f64 = 10.0;

/// Decodes one stored entity (`EntityType.loadEntityRecursive` without passengers' records).
/// Simulated kinds (items, orbs, falling blocks, primed TNT) become records; static types
/// become records when [`static_entity::decode`] accepts them; everything else, and any
/// simulated compound Plank cannot read (no valid `Pos`, an item with no stack), stays opaque.
pub fn decode(stored: &Compound) -> Decoded {
    decode_record(stored).map_or_else(|| Decoded::Opaque(stored.clone()), Decoded::Record)
}

fn decode_record(stored: &Compound) -> Option<Box<Entity>> {
    let name = stored.string("id")?;
    let type_id = types::type_id(name)?;
    let (kind, kind_keys): (EntityKind, &[&str]) = match name {
        "minecraft:item" => (
            EntityKind::Item(Box::new(ItemEntity::from_nbt(stored)?)),
            ITEM_KEYS,
        ),
        "minecraft:experience_orb" => (EntityKind::ExperienceOrb(decode_orb(stored)), ORB_KEYS),
        "minecraft:falling_block" => (
            EntityKind::FallingBlock(decode_falling(stored)),
            FALLING_KEYS,
        ),
        "minecraft:tnt" => (EntityKind::PrimedTnt(decode_tnt(stored)), TNT_KEYS),
        _ => {
            let entity = static_entity::decode(stored)?;
            let base = decode_base(stored, type_id, &[])?;
            return Some(Box::new(Entity {
                base,
                kind: EntityKind::Static(entity),
            }));
        }
    };
    let base = decode_base(stored, type_id, kind_keys)?;
    Some(Box::new(Entity { base, kind }))
}

/// The disk form of a record (`Entity.save`), `None` for a kind that is never saved or a
/// record that cannot be encoded (an item whose stack does not encode).
pub fn encode(entity: &Entity) -> Option<Compound> {
    if let EntityKind::Static(stored) = &entity.kind {
        return Some(stored.raw.clone());
    }
    if !types::info(entity.base.type_id).is_none_or(|info| info.serializable) {
        return None;
    }
    let name = types::type_name(entity.base.type_id)?;
    let mut base = entity.base.clone();
    if let EntityKind::Item(item) = &entity.kind {
        // The M7 item keeps its own copy of the moving fields until IT (W2) moves them into
        // the base; its copy is the live one.
        base.pos = Vec3::new(item.pos[0], item.pos[1], item.pos[2]);
        base.motion = Vec3::new(item.motion[0], item.motion[1], item.motion[2]);
        base.yaw = item.yaw;
        base.pitch = item.pitch;
        base.on_ground = item.on_ground;
        base.no_gravity = item.no_gravity;
        if base.uuid == 0 {
            base.uuid = item.uuid;
        }
    }
    let mut out = encode_common(name, &base);
    match &entity.kind {
        EntityKind::Item(item) => encode_item(&mut out, item)?,
        EntityKind::ExperienceOrb(orb) => encode_orb(&mut out, orb),
        EntityKind::FallingBlock(falling) => encode_falling(&mut out, falling),
        EntityKind::PrimedTnt(tnt) => encode_tnt(&mut out, tnt),
        EntityKind::Static(_) => {}
    }
    if !base.passengers.is_empty() {
        out.insert(
            "Passengers",
            Tag::List(base.passengers.iter().cloned().map(Tag::Compound).collect()),
        );
    }
    for (key, value) in base.unknown.iter() {
        if !out.contains_key(key) {
            out.insert(key, value.clone());
        }
    }
    Some(out)
}

// =============================================================================================
// Common keys
// =============================================================================================

/// The common keys of `stored` into a fresh base of type `type_id` (id 0: the caller assigns
/// one; a missing `UUID` reads as 0). `None` without a valid `Pos`. Keys outside the common
/// set and `kind_keys` go to the unknown keys, in disk order.
fn decode_base(stored: &Compound, type_id: i32, kind_keys: &[&str]) -> Option<EntityBase> {
    let pos = vec3(stored, "Pos")?;
    let (width, height) = types::info(type_id).map_or((0.0, 0.0), |i| (i.width, i.height));
    let mut base = EntityBase::new(
        0,
        read_uuid(stored, "UUID").unwrap_or(0),
        type_id,
        pos,
        width,
        height,
    );
    if let Some(motion) = vec3(stored, "Motion") {
        let clamp = |v: f64| if v.abs() > MAX_LOADED_MOTION { 0.0 } else { v };
        base.motion = Vec3::new(clamp(motion.x), clamp(motion.y), clamp(motion.z));
    }
    if let Some((yaw, pitch)) = rotation(stored) {
        base.yaw = if yaw.is_finite() { yaw } else { 0.0 };
        base.pitch = if pitch.is_finite() {
            (pitch % 360.0).clamp(-90.0, 90.0)
        } else {
            0.0
        };
        base.old_yaw = base.yaw;
        base.old_pitch = base.pitch;
    }
    base.fall_distance = stored.double("fall_distance").unwrap_or(0.0);
    base.remaining_fire_ticks = i32::from(stored.short("Fire").unwrap_or(0));
    if let Some(air) = stored.short("Air") {
        base.air = i32::from(air);
    }
    base.on_ground = stored.boolean("OnGround").unwrap_or(false);
    base.invulnerable = stored.boolean("Invulnerable").unwrap_or(false);
    base.portal_cooldown = stored.int("PortalCooldown").unwrap_or(0);
    base.invulnerable_time = stored.int("invulnerable_time").unwrap_or(0);
    base.custom_name = stored.get("CustomName").cloned();
    base.custom_name_visible = stored.boolean("CustomNameVisible").unwrap_or(false);
    base.silent = stored.boolean("Silent").unwrap_or(false);
    base.no_gravity = stored.boolean("NoGravity").unwrap_or(false);
    base.glowing = stored.boolean("Glowing").unwrap_or(false);
    base.ticks_frozen = stored.int("TicksFrozen").unwrap_or(0);
    base.has_visual_fire = stored.boolean("HasVisualFire").unwrap_or(false);
    base.tags = stored.list("Tags").map_or_else(Vec::new, |tags| {
        tags.iter()
            .filter_map(Tag::as_str)
            .map(str::to_owned)
            .collect()
    });
    base.custom_data = stored.compound("data").filter(|c| !c.is_empty()).cloned();
    base.passengers = stored.list("Passengers").map_or_else(Vec::new, |list| {
        list.iter().filter_map(Tag::as_compound).cloned().collect()
    });
    for (key, value) in stored.iter() {
        if !COMMON_KEYS.contains(&key) && !kind_keys.contains(&key) {
            base.unknown.insert(key, value.clone());
        }
    }
    Some(base)
}

/// The common keys of `base`, in vanilla's order, before the kind's keys.
fn encode_common(name: &str, base: &EntityBase) -> Compound {
    let doubles = |v: Vec3| Tag::List(vec![Tag::Double(v.x), Tag::Double(v.y), Tag::Double(v.z)]);
    // Saved as shorts, like vanilla's `(short)` casts.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (short) casts")]
    let (fire, air) = (base.remaining_fire_ticks as i16, base.air as i16);
    let mut out = Compound::new()
        .with("id", name)
        .with("Pos", doubles(base.pos))
        .with("Motion", doubles(base.motion))
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(base.yaw), Tag::Float(base.pitch)]),
        )
        .with("fall_distance", base.fall_distance)
        .with("Fire", fire)
        .with("Air", air)
        .with("OnGround", base.on_ground)
        .with("Invulnerable", base.invulnerable)
        .with("PortalCooldown", base.portal_cooldown);
    if base.invulnerable_time > 0 {
        out.insert("invulnerable_time", base.invulnerable_time);
    }
    out.insert("UUID", uuid_tag(base.uuid));
    if let Some(name) = &base.custom_name {
        out.insert("CustomName", name.clone());
    }
    if base.custom_name_visible {
        out.insert("CustomNameVisible", true);
    }
    if base.silent {
        out.insert("Silent", true);
    }
    if base.no_gravity {
        out.insert("NoGravity", true);
    }
    if base.glowing {
        out.insert("Glowing", true);
    }
    if base.ticks_frozen > 0 {
        out.insert("TicksFrozen", base.ticks_frozen);
    }
    if base.has_visual_fire {
        out.insert("HasVisualFire", true);
    }
    if !base.tags.is_empty() {
        out.insert(
            "Tags",
            Tag::List(base.tags.iter().cloned().map(Tag::String).collect()),
        );
    }
    if let Some(data) = base.custom_data.as_ref().filter(|c| !c.is_empty()) {
        out.insert("data", data.clone());
    }
    out
}

// =============================================================================================
// Kind keys
// =============================================================================================

fn encode_item(out: &mut Compound, item: &ItemEntity) -> Option<()> {
    let stack: &ItemStack = item.stack();
    // Saved as shorts, like vanilla's `(short)` casts.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (short) casts")]
    let (age, delay) = (item.age as i16, item.pickup_delay as i16);
    out.insert("Health", item.health);
    out.insert("Age", age);
    out.insert("PickupDelay", delay);
    if let Some(thrower) = item.thrower {
        out.insert("Thrower", uuid_tag(thrower));
    }
    if let Some(owner) = item.owner {
        out.insert("Owner", uuid_tag(owner));
    }
    if !stack.is_empty() {
        out.insert("Item", stack.to_nbt().ok()?);
    }
    Some(())
}

fn decode_orb(stored: &Compound) -> ExperienceOrb {
    let mut orb = ExperienceOrb::new(stored.int("Value").unwrap_or(0));
    orb.health = stored.short("Health").unwrap_or(orb.health);
    orb.age = i32::from(stored.short("Age").unwrap_or(0));
    orb.count = stored.int("Count").unwrap_or(1).max(1);
    orb
}

fn encode_orb(out: &mut Compound, orb: &ExperienceOrb) {
    // Saved as a short, like vanilla's `(short)` cast.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (short) cast")]
    let age = orb.age as i16;
    out.insert("Health", orb.health);
    out.insert("Age", age);
    out.insert("Value", orb.value);
    out.insert("Count", orb.count);
}

/// `FallingBlockEntity.readAdditionalSaveData`.
fn decode_falling(stored: &Compound) -> FallingBlockEntity {
    let sand = default_state("minecraft:sand").unwrap_or(0);
    let state = stored
        .string("BlockState")
        .and_then(parse_state)
        .filter(|&s| !plank_data::blocks::is_air(s))
        .unwrap_or(sand);
    // `startPos` is synched only: a loaded block starts from the origin, like vanilla.
    let mut falling = FallingBlockEntity::new(state, BlockPos::new(0, 0, 0));
    falling.time = stored.int("Time").unwrap_or(0);
    if stored.contains_key("HurtEntities") {
        falling.hurt_entities = stored.boolean("HurtEntities").unwrap_or(false);
        falling.fall_damage_per_distance = stored.float("FallHurtAmount").unwrap_or(0.0);
        falling.fall_damage_max = stored.int("FallHurtMax").unwrap_or(40);
    } else if is_anvil(state) {
        falling.hurt_entities = true;
    }
    falling.drop_item = stored.boolean("DropItem").unwrap_or(true);
    falling.block_data = stored.compound("TileEntityData").cloned();
    falling.cancel_drop = stored.boolean("CancelDrop").unwrap_or(false);
    falling
}

fn encode_falling(out: &mut Compound, falling: &FallingBlockEntity) {
    out.insert("BlockState", state_string(falling.state));
    out.insert("Time", falling.time);
    out.insert("DropItem", falling.drop_item);
    out.insert("HurtEntities", falling.hurt_entities);
    out.insert("FallHurtAmount", falling.fall_damage_per_distance);
    out.insert("FallHurtMax", falling.fall_damage_max);
    if let Some(data) = &falling.block_data {
        out.insert("TileEntityData", data.clone());
    }
    out.insert("CancelDrop", falling.cancel_drop);
}

/// `PrimedTnt.readAdditionalSaveData`.
fn decode_tnt(stored: &Compound) -> PrimedTnt {
    let tnt = default_state("minecraft:tnt").unwrap_or(0);
    let state = stored
        .string("block_state")
        .and_then(parse_state)
        .unwrap_or(tnt);
    let mut primed = PrimedTnt::new(state, read_uuid(stored, "owner"));
    primed.fuse = stored.short("fuse").map_or(DEFAULT_FUSE, i32::from);
    primed.explosion_power = stored
        .float("explosion_power")
        .unwrap_or(DEFAULT_EXPLOSION_POWER)
        .clamp(0.0, 128.0);
    primed
}

#[allow(
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    reason = "vanilla's (short) cast and its comparison with the exact default power"
)]
fn encode_tnt(out: &mut Compound, tnt: &PrimedTnt) {
    out.insert("fuse", tnt.fuse as i16);
    out.insert("block_state", state_string(tnt.block_state));
    if tnt.explosion_power != DEFAULT_EXPLOSION_POWER {
        out.insert("explosion_power", tnt.explosion_power);
    }
    if let Some(owner) = tnt.owner {
        out.insert("owner", uuid_tag(owner));
    }
}

// =============================================================================================
// Block state strings (26.3)
// =============================================================================================

/// The 26.3 string form of a block state: the block name, then the properties that differ
/// from the block's default state in brackets (`minecraft:anvil[facing=east]`). An unknown
/// state writes as air.
pub fn state_string(state: u16) -> String {
    let Some(block) = block_of_state(state) else {
        return "minecraft:air".to_owned();
    };
    let defaults = block
        .property_values(block.default_state)
        .unwrap_or_default();
    let values = block.property_values(state).unwrap_or_default();
    let changed: Vec<String> = values
        .iter()
        .zip(&defaults)
        .filter(|(value, default)| value != default)
        .map(|((name, value), _)| format!("{name}={value}"))
        .collect();
    if changed.is_empty() {
        block.name.to_owned()
    } else {
        format!("{}[{}]", block.name, changed.join(","))
    }
}

/// Reads a block state string (`name` or `name[key=value,...]`, the namespace optional);
/// unknown properties and values keep the default, an unknown block is `None`.
pub fn parse_state(text: &str) -> Option<u16> {
    let (name, properties) = match text.split_once('[') {
        Some((name, rest)) => (name, rest.strip_suffix(']')?),
        None => (text, ""),
    };
    let name = name.trim();
    let block = if name.contains(':') {
        block(name)?
    } else {
        block(&format!("minecraft:{name}"))?
    };
    let pairs = properties
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()));
    Some(block.state_with_lenient(pairs).state)
}

fn is_anvil(state: u16) -> bool {
    block_of_state(state).is_some_and(|b| {
        matches!(
            b.name,
            "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil"
        )
    })
}

// =============================================================================================
// Helpers
// =============================================================================================

/// `Rotation` as yaw and pitch (floats on disk).
#[allow(clippy::cast_possible_truncation, reason = "floats on disk")]
fn rotation(stored: &Compound) -> Option<(f32, f32)> {
    match stored.numbers("Rotation")?.as_slice() {
        [yaw, pitch] => Some((*yaw as f32, *pitch as f32)),
        _ => None,
    }
}

fn vec3(stored: &Compound, key: &str) -> Option<Vec3> {
    match stored.numbers(key)?.as_slice() {
        [x, y, z] if x.is_finite() && y.is_finite() && z.is_finite() => Some(Vec3::new(*x, *y, *z)),
        _ => None,
    }
}

fn read_uuid(stored: &Compound, key: &str) -> Option<u128> {
    match stored.int_array(key)? {
        parts @ [_, _, _, _] => Some(parts.iter().fold(0u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    }
}
