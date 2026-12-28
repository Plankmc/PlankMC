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
//! `explosion_power` (only when not 4), `owner`. The falling block's `BlockState` and the
//! TNT's `block_state` use vanilla's block state codec (`BlockState.CODEC`): a block's default
//! state is its **name string** (`"minecraft:red_sand"`, D9 amendment after S7 and S8), any
//! other state the dispatched compound `{id: name, properties: {every property: value}}`
//! (M10 W5 capture). Reading takes either form (properties leniently: a missing or bad value
//! keeps the default); Plank's own earlier `name[key=value]` strings still read; any other tag
//! (Paper ignores a `{Name: …}` compound) reads as the kind's default block.
//!
//! A display, an interaction and a marker are records too ([`super::display`],
//! [`super::interaction`]; a marker has only the common keys).
//!
//! M10b (design B14): the 13 projectile types decode and encode through
//! [`super::projectile::nbt`] and `minecraft:area_effect_cloud` through [`super::cloud`]; their
//! codecs read the common keys with `decode_common`.

use std::borrow::Cow;

use plank_data::blocks::{block_of_state, default_state};
use plank_data::registry::full_name;
use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::display::Display;
use super::falling_block::FallingBlockEntity;
use super::interaction::{self, Interaction};
use super::item::{ItemEntity, uuid_tag};
use super::orb::ExperienceOrb;
use super::tnt::{DEFAULT_EXPLOSION_POWER, DEFAULT_FUSE, PrimedTnt};
use super::{Entity, EntityBase, EntityKind, static_entity, types};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// What a stored entity compound decodes into.
#[derive(Debug, Clone, PartialEq)]
pub enum Decoded {
    /// A record of the store (its id is assigned by the caller).
    Record(Box<Entity>),
    /// Kept as stored and written back unchanged (D9).
    Opaque(Compound),
}

/// What loading a new document into an existing entity does (`Entity.load`, the `/data`
/// path): a record, a discarded entity (an item entity whose stack read empty), or a refused
/// document (a non-finite position or rotation).
#[derive(Debug, Clone, PartialEq)]
pub enum LoadOutcome {
    /// The loaded record of the store.
    Record(Box<Entity>),
    /// The entity discarded itself while loading (`ItemEntity` with the empty stack).
    Discarded,
    /// `Entity.load` refused the document.
    Invalid,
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
///
/// A mob's constructor draws come from a scratch random here; a level loading entities uses
/// [`decode_with`] and its entity random.
pub fn decode(stored: &Compound) -> Decoded {
    decode_with(stored, &mut JavaRandom::new(0))
}

/// [`decode`] with the constructor draws of a mob (M11a design D5: UUID, yaw, species fields)
/// made from `e`, the level's entity random, before its keys are read. Other kinds draw
/// nothing here.
pub fn decode_with(stored: &Compound, e: &mut JavaRandom) -> Decoded {
    decode_record(stored, e).map_or_else(|| Decoded::Opaque(stored.clone()), Decoded::Record)
}

/// Loads `stored` as the new document of an existing entity of type `name` (the `/data`
/// command path, `Entity.load`). Unlike the chunk decoder, a missing or unreadable field
/// takes its load default (a missing `Pos` is the origin, a missing `Item` is the empty stack
/// that discards the item entity), and a non-finite position or rotation is refused.
pub fn load_document(stored: &Compound, name: &str) -> LoadOutcome {
    let mut document = stored.clone();
    document.insert("id", name);
    if prepare_load_document(&mut document).is_err() {
        return LoadOutcome::Invalid;
    }
    match decode_record_mode(&document, &mut JavaRandom::new(0), true) {
        DecodedRecord::Record(record) => LoadOutcome::Record(record),
        DecodedRecord::Discarded => LoadOutcome::Discarded,
        DecodedRecord::Failed => LoadOutcome::Invalid,
    }
}

/// What applying a `/data` document to a live entity did (`Entity.load` on the same
/// entity, the `/data` command path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppliedLoad {
    /// The entity read the document.
    Kept,
    /// The entity discarded itself while loading (`ItemEntity` with the empty stack).
    Discarded,
    /// `Entity.load` refused the document.
    Invalid,
}

/// Applies `stored` to the live entity `id` as `EntityDataAccessor.setData` does: `load`
/// runs on the same entity. The common fields are read onto the live base of every kind,
/// keeping the runtime state no key writes (the id, the counters, the physics memory, the
/// passenger links, the synched values); a mob's own record is read in place too (the
/// dragon's nearest crystal, a mob's target or aggressive flag stay), while another kind's
/// record is rebuilt from the document.
pub fn load_into(world: &mut dyn BlockWorld, id: i32, stored: &Compound) -> AppliedLoad {
    let Some(type_id) = world
        .context()
        .entities
        .get(id)
        .map(|entity| entity.base.type_id)
    else {
        return AppliedLoad::Invalid;
    };
    let Some(name) = types::type_name(type_id) else {
        return AppliedLoad::Invalid;
    };
    let mut document = stored.clone();
    document.insert("id", name);
    if prepare_load_document(&mut document).is_err() {
        return AppliedLoad::Invalid;
    }
    let decoded = match decode_record_mode(&document, &mut JavaRandom::new(0), true) {
        DecodedRecord::Record(record) => record,
        DecodedRecord::Discarded => {
            let _ = world
                .context()
                .entities
                .remove(id, super::RemovalReason::Discarded);
            return AppliedLoad::Discarded;
        }
        DecodedRecord::Failed => return AppliedLoad::Invalid,
    };
    // `readAdditionalSaveData`'s `setPhase` ends the old phase (the flaming phase discards
    // its breath cloud) before the remaining keys are read.
    let old_phase = world.context().entities.get(id).and_then(dragon_phase);
    let new_phase = dragon_phase(&decoded);
    if let (Some(old), Some(new)) = (old_phase, new_phase)
        && old != new
    {
        super::mob::kinds::ender_dragon::record::set_phase(world, id, new);
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return AppliedLoad::Invalid;
    };
    let cube_size = super::mob::kinds::slime::size_in(entity);
    load_record(entity, *decoded, &document);
    let resized = super::mob::kinds::slime::size_in(entity) != cube_size;
    // After the first tick `readAdditionalSaveData` checks the bed itself.
    if matches!(entity.kind, EntityKind::Mob(_)) && entity.base.tick_count > 0 {
        let mut players = super::players::NoPlayers;
        let mut cx = super::mob::MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        if cx.is_sleeping() && !cx.set_pos_to_bed() {
            cx.stop_sleeping();
        }
    }
    world.context().entities.moved(id);
    if resized {
        super::physics::fluid::splash_after_resize(world, id);
    }
    AppliedLoad::Kept
}

/// `TypedEntityData.loadInto(Entity)` (the `entity_data` of a spawn egg): `data` merged over
/// the entity's saved form and loaded back onto it, its type and UUID kept. Data holding
/// nothing but an `id` changes nothing.
pub fn apply_entity_data(entity: &mut Entity, data: &Compound) -> AppliedLoad {
    if data.iter().all(|(key, _)| key == "id") {
        return AppliedLoad::Kept;
    }
    let (Some(mut document), Some(name)) = (encode(entity), types::type_name(entity.base.type_id))
    else {
        return AppliedLoad::Invalid;
    };
    crate::block_entity::spawner::merge(&mut document, data);
    // Two names merge key by key; one that is then no text component is left out, as
    // `Entity.load` leaves it out.
    if data.contains_key("CustomName")
        && document
            .get("CustomName")
            .is_some_and(|name| !plank_items::strict::is_readable_text(name))
    {
        document.remove("CustomName");
    }
    document.insert("id", name);
    if prepare_load_document(&mut document).is_err() {
        return AppliedLoad::Invalid;
    }
    let decoded = match decode_record_mode(&document, &mut JavaRandom::new(0), true) {
        DecodedRecord::Record(record) => record,
        DecodedRecord::Discarded => return AppliedLoad::Discarded,
        DecodedRecord::Failed => return AppliedLoad::Invalid,
    };
    let uuid = entity.base.uuid;
    load_record(entity, *decoded, &document);
    entity.base.uuid = uuid;
    AppliedLoad::Kept
}

/// Reads the decoded form of `document` onto the live `entity` (see [`load_into`]).
fn load_record(entity: &mut Entity, decoded: Entity, document: &Compound) {
    let Entity {
        base: loaded_base,
        kind: loaded_kind,
    } = decoded;
    let type_id = entity.base.type_id;
    entity.base.apply_load(&loaded_base);
    match &mut entity.kind {
        EntityKind::Mob(mob) => {
            super::data::sync_loaded_name(&mut entity.base);
            super::mob::nbt::load_live(
                &mut entity.base,
                mob,
                document,
                type_id,
                &mut JavaRandom::new(0),
            );
            super::mob::spawn::sync_data(entity);
            if let EntityKind::Mob(mob) = &entity.kind
                && mob.mob.sleeping_pos.is_some()
            {
                super::mob::sync_sleep_data(type_id, &mut entity.base.data, mob.mob.sleeping_pos);
            }
        }
        // A text the document lacks keeps its value, so a display is read in place.
        EntityKind::Display(display) => {
            display.read(document);
            display.sync_loaded(&mut entity.base);
        }
        EntityKind::Interaction(interaction) => {
            interaction.read(document);
            interaction.sync(&mut entity.base);
        }
        EntityKind::Vehicle(vehicle) => {
            if let EntityKind::Vehicle(loaded) = loaded_kind {
                vehicle.load_over(loaded);
            }
        }
        kind => *kind = loaded_kind,
    }
    if matches!(&entity.kind, EntityKind::Mob(_)) {
        // The dimensions follow the loaded species state (`getDimensions`).
        let EntityKind::Mob(mob) = &entity.kind else {
            unreachable!();
        };
        let (width, height) = super::mob::box_dimensions(mob, type_id);
        entity.base.width = width;
        entity.base.height = height;
        entity.base.needs_sync = true;
    }
}

/// The ender dragon's current phase, `None` for another entity.
fn dragon_phase(entity: &Entity) -> Option<super::mob::kinds::ender_dragon::phases::DragonPhase> {
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    match &mob.species {
        super::mob::species::Species::EnderDragon(dragon) => Some(dragon.phase()),
        _ => None,
    }
}

impl EntityBase {
    /// The common fields `Entity.load` reads, from a decoded base. The runtime-only fields
    /// stay: the id, UUID and type, the counters and flags no key writes, the synched
    /// values, the passenger links, the unknown keys and the movement memory.
    fn apply_load(&mut self, loaded: &Self) {
        self.width = loaded.width;
        self.height = loaded.height;
        self.pos = loaded.pos;
        self.old_pos = loaded.old_pos;
        // `Entity.load` ends in `reapplyPosition`.
        self.forget_known_position();
        self.motion = loaded.motion;
        self.yaw = loaded.yaw;
        self.pitch = loaded.pitch;
        self.old_yaw = loaded.old_yaw;
        self.old_pitch = loaded.old_pitch;
        self.fall_distance = loaded.fall_distance;
        self.remaining_fire_ticks = loaded.remaining_fire_ticks;
        self.air = loaded.air;
        self.on_ground = loaded.on_ground;
        self.invulnerable = loaded.invulnerable;
        self.invulnerable_time = loaded.invulnerable_time;
        self.portal_cooldown = loaded.portal_cooldown;
        self.custom_name.clone_from(&loaded.custom_name);
        self.custom_name_visible = loaded.custom_name_visible;
        self.silent = loaded.silent;
        self.no_gravity = loaded.no_gravity;
        self.glowing = loaded.glowing;
        self.ticks_frozen = loaded.ticks_frozen;
        self.has_visual_fire = loaded.has_visual_fire;
        self.tags.clone_from(&loaded.tags);
        self.custom_data.clone_from(&loaded.custom_data);
        self.needs_sync = true;
        apply_synched_flags(self);
    }
}

/// The synched values `Entity.load` sets from the common keys, set or reset like vanilla's
/// setters (a loaded `false` clears what a previous document set).
fn apply_synched_flags(base: &mut EntityBase) {
    use super::data::{DataValue, index};
    let type_id = base.type_id;
    let flags = [
        ("DATA_SILENT", base.silent),
        ("DATA_NO_GRAVITY", base.no_gravity),
        ("DATA_CUSTOM_NAME_VISIBLE", base.custom_name_visible),
    ];
    for (name, value) in flags {
        if let Some(slot) = index(type_id, name) {
            if value {
                base.data.set(slot, DataValue::Boolean(true));
            } else {
                base.data.reset(slot);
            }
        }
    }
    if let Some(slot) = index(type_id, "DATA_SHARED_FLAGS_ID") {
        let current = match base.data.get(slot) {
            Some(DataValue::Byte(flags)) => *flags,
            _ => 0,
        };
        let flags = if base.glowing {
            current | 1 << 6
        } else {
            current & !(1 << 6)
        };
        if flags == 0 {
            base.data.reset(slot);
        } else {
            base.data.set(slot, DataValue::Byte(flags));
        }
    }
    if let Some(slot) = index(type_id, "DATA_TICKS_FROZEN") {
        if base.ticks_frozen > 0 {
            base.data.set(slot, DataValue::Int(base.ticks_frozen));
        } else {
            base.data.reset(slot);
        }
    }
}

/// The bounds `Entity.load` clamps a stored position to.
const LOAD_MAX_HORIZONTAL: f64 = 3.000_051_2E7;
const LOAD_MAX_VERTICAL: f64 = 2.0E7;

/// Makes the document ready for the command load: `Pos` missing or unreadable becomes the
/// origin (a readable non-finite one is refused: `Entity.load` throws), and a readable
/// non-finite `Rotation` is refused. A missing or unreadable `Rotation` reads as zero in
/// [`decode_base`].
fn prepare_load_document(document: &mut Compound) -> Result<(), ()> {
    let pos = match document.numbers("Pos") {
        Some(values) if values.len() == 3 => {
            if values.iter().any(|value| !value.is_finite()) {
                return Err(());
            }
            [
                values[0].clamp(-LOAD_MAX_HORIZONTAL, LOAD_MAX_HORIZONTAL),
                values[1].clamp(-LOAD_MAX_VERTICAL, LOAD_MAX_VERTICAL),
                values[2].clamp(-LOAD_MAX_HORIZONTAL, LOAD_MAX_HORIZONTAL),
            ]
        }
        _ => [0.0, 0.0, 0.0],
    };
    document.insert(
        "Pos",
        Tag::List(vec![
            Tag::Double(pos[0]),
            Tag::Double(pos[1]),
            Tag::Double(pos[2]),
        ]),
    );
    if let Some(rotation) = document.numbers("Rotation")
        && rotation.len() == 2
        && rotation.iter().any(|value| !value.is_finite())
    {
        return Err(());
    }
    Ok(())
}

enum DecodedRecord {
    Record(Box<Entity>),
    Discarded,
    Failed,
}

fn decode_record(stored: &Compound, e: &mut JavaRandom) -> Option<Box<Entity>> {
    match decode_record_mode(stored, e, false) {
        DecodedRecord::Record(record) => Some(record),
        DecodedRecord::Discarded | DecodedRecord::Failed => None,
    }
}

fn decode_record_mode(stored: &Compound, e: &mut JavaRandom, load: bool) -> DecodedRecord {
    decode_record_inner(stored, e, load).unwrap_or(DecodedRecord::Failed)
}

/// `stored` with the namespace written out in the ids that the kinds below compare or keep
/// as they are: the type's, and those of the stacks a record saves back as stored (`Item`,
/// `Items`, `equipment`). Borrowed when none lacks it.
fn with_full_ids(stored: &Compound) -> Cow<'_, Compound> {
    let mut out = Cow::Borrowed(stored);
    if let Some(Cow::Owned(id)) = stored.string("id").map(full_name) {
        out.to_mut().insert("id", id);
    }
    if let Some(item) = stored.compound("Item").and_then(with_full_item_id) {
        out.to_mut().insert("Item", item);
    }
    if let Some(items) = stored.list("Items") {
        let named: Vec<_> = items
            .iter()
            .map(|entry| entry.as_compound().and_then(with_full_item_id))
            .collect();
        if named.iter().any(Option::is_some) {
            let items = items
                .iter()
                .zip(named)
                .map(|(entry, named)| named.map_or_else(|| entry.clone(), Tag::Compound))
                .collect();
            out.to_mut().insert("Items", Tag::List(items));
        }
    }
    if let Some(equipment) = stored.compound("equipment") {
        let mut worn = Cow::Borrowed(equipment);
        for (slot, stack) in equipment.iter() {
            if let Some(stack) = stack.as_compound().and_then(with_full_item_id) {
                worn.to_mut().insert(slot, stack);
            }
        }
        if let Cow::Owned(worn) = worn {
            out.to_mut().insert("equipment", worn);
        }
    }
    out
}

/// A readable stack whose item was named without its namespace, with it written out; one
/// Plank cannot read stays as stored.
fn with_full_item_id(stored: &Compound) -> Option<Compound> {
    let Cow::Owned(id) = full_name(stored.string("id")?) else {
        return None;
    };
    let mut stack = stored.clone();
    stack.insert("id", id);
    let mut read = stack.clone();
    read.remove("Slot");
    (!plank_items::ItemSlot::from_nbt(&read).is_locked()).then_some(stack)
}

fn decode_record_inner(stored: &Compound, e: &mut JavaRandom, load: bool) -> Option<DecodedRecord> {
    if let Cow::Owned(stored) = with_full_ids(stored) {
        return decode_record_inner(&stored, e, load);
    }
    let name = stored.string("id")?;
    // The content gate: an entity type only the other version has is unknown here, so its
    // stored compound stays opaque (and unchanged) in a session of this version.
    let type_id = i32::try_from(plank_data::registry::id_in_version(
        "minecraft:entity_type",
        name,
    )?)
    .ok()?;
    // M11a: the simulated mobs (MB); anything else falls through as before.
    if let Some(mob) = super::mob::nbt::decode(stored, name, type_id, e) {
        return Some(DecodedRecord::Record(mob));
    }
    // M11d SK-V: boats and minecarts are live vehicle records (the common base and the
    // record together; a compound without a valid `Pos` stays opaque).
    if let Some((base, vehicle)) = super::vehicle::nbt::decode_with_base(stored) {
        return Some(DecodedRecord::Record(Box::new(Entity {
            base,
            kind: EntityKind::Vehicle(vehicle),
        })));
    }
    let (kind, kind_keys): (EntityKind, &[&str]) = match name {
        "minecraft:item" => {
            let item = if load {
                let item = ItemEntity::loaded_from_nbt(stored)?;
                if item.is_empty() {
                    return Some(DecodedRecord::Discarded);
                }
                item
            } else {
                ItemEntity::from_nbt(stored)?
            };
            (EntityKind::Item(Box::new(item)), ITEM_KEYS)
        }
        "minecraft:experience_orb" => (EntityKind::ExperienceOrb(decode_orb(stored)), ORB_KEYS),
        "minecraft:falling_block" => (
            EntityKind::FallingBlock(decode_falling(stored)),
            FALLING_KEYS,
        ),
        "minecraft:tnt" => (EntityKind::PrimedTnt(decode_tnt(stored)), TNT_KEYS),
        // M10b (B14): the projectile kinds and the cloud own their codecs.
        _ if super::projectile::nbt::is_projectile_type(name) => {
            return super::projectile::nbt::decode(stored, name, type_id)
                .map(DecodedRecord::Record);
        }
        "minecraft:area_effect_cloud" => {
            return super::cloud::decode(stored, type_id).map(DecodedRecord::Record);
        }
        // M11c1 LT: a summoned bolt (never stored on disk).
        "minecraft:lightning_bolt" if super::lightning::SIMULATED => {
            return super::lightning::decode(stored, type_id, e).map(DecodedRecord::Record);
        }
        "minecraft:evoker_fangs" if super::fangs::SIMULATED => {
            return super::fangs::decode(stored, type_id).map(DecodedRecord::Record);
        }
        "minecraft:ominous_item_spawner" => {
            return super::ominous_item_spawner::decode(stored, type_id).map(DecodedRecord::Record);
        }
        "minecraft:block_display" | "minecraft:item_display" | "minecraft:text_display" => {
            let mut display = Display::of_type(name)?;
            let mut base = decode_common(stored, type_id, display.keys())?;
            display.read(stored);
            display.sync_loaded(&mut base);
            let kind = EntityKind::Display(Box::new(display));
            return Some(DecodedRecord::Record(Box::new(Entity { base, kind })));
        }
        "minecraft:interaction" => {
            let mut interaction = Interaction::default();
            let mut base = decode_common(stored, type_id, interaction::KEYS)?;
            interaction.read(stored);
            interaction.sync(&mut base);
            let kind = EntityKind::Interaction(interaction);
            return Some(DecodedRecord::Record(Box::new(Entity { base, kind })));
        }
        "minecraft:marker" => {
            let mut base = decode_common(stored, type_id, &[])?;
            // Nothing can ride a marker: the passengers it lists are dropped.
            base.passengers.clear();
            let kind = EntityKind::Marker;
            return Some(DecodedRecord::Record(Box::new(Entity { base, kind })));
        }
        _ => {
            let entity = static_entity::decode(stored)?;
            let mut base = decode_base(stored, type_id, &[])?;
            static_entity::armor_stand::apply_dimensions(&mut base, &entity);
            return Some(DecodedRecord::Record(Box::new(Entity {
                base,
                kind: EntityKind::Static(entity),
            })));
        }
    };
    let mut base = decode_base(stored, type_id, kind_keys)?;
    load_synched_flags(&mut base);
    if matches!(kind, EntityKind::Mob(_)) {
        super::data::sync_loaded_name(&mut base);
    }
    Some(DecodedRecord::Record(Box::new(Entity { base, kind })))
}

/// The synched values `Entity.load` sets from the common keys (`setSilent`, `setNoGravity`,
/// `setGlowingTag`, `setCustomNameVisible`, `setTicksFrozen`): set when they differ from the
/// slot's default, dirty like vanilla's, so the pairing carries them (`NoGravity:1b` pairs with
/// `[5=true]`) and the first tracker update sends them again. The custom name's component is
/// synched for creatures ([`super::data::sync_loaded_name`]).
fn load_synched_flags(base: &mut EntityBase) {
    use super::data::{DataValue, index};
    let type_id = base.type_id;
    let flags = [
        ("DATA_SILENT", base.silent),
        ("DATA_NO_GRAVITY", base.no_gravity),
        ("DATA_CUSTOM_NAME_VISIBLE", base.custom_name_visible),
    ];
    for (name, value) in flags {
        if value && let Some(slot) = index(type_id, name) {
            base.data.set(slot, DataValue::Boolean(true));
        }
    }
    if base.glowing
        && let Some(slot) = index(type_id, "DATA_SHARED_FLAGS_ID")
    {
        let current = match base.data.get(slot) {
            Some(DataValue::Byte(flags)) => *flags,
            _ => 0,
        };
        base.data.set(slot, DataValue::Byte(current | 1 << 6));
    }
    if base.ticks_frozen > 0
        && let Some(slot) = index(type_id, "DATA_TICKS_FROZEN")
    {
        base.data.set(slot, DataValue::Int(base.ticks_frozen));
    }
}

/// The disk form of a record (`Entity.save`), `None` for a kind that is never saved or a
/// record that cannot be encoded (an item whose stack does not encode).
pub fn encode(entity: &Entity) -> Option<Compound> {
    // A type that is never saved (`noSave`: leash knots among the static kinds).
    if !types::info(entity.base.type_id).is_none_or(|info| info.serializable) {
        return None;
    }
    if let EntityKind::Static(stored) = &entity.kind {
        // `Entity.save` writes the common keys from the live fields, then the kind's own
        // `addAdditionalSaveData` (an armor stand's flags, pose, equipment and disabled slots
        // among them) from the stand's stored state; keys Plank does not own stay unchanged.
        let name = types::type_name(entity.base.type_id)?;
        let mut out = stored.raw.clone();
        // `Passengers` is written by `encode_root` from the live graph (or kept as stored).
        for key in COMMON_KEYS {
            if *key != "Passengers" {
                out.remove(key);
            }
        }
        let live = encode_common(name, &entity.base);
        for (key, value) in live.iter() {
            out.insert(key, value.clone());
        }
        // A cushion's riders come and go, so its stored list is never trusted: the riders
        // Plank cannot read are written back, and `encode_root` adds the live ones.
        if stored.kind() == Some(static_entity::StaticKind::Cushion) {
            out.remove("Passengers");
            if let Some(passengers) = passengers_tag(&[], &entity.base.passengers, &|_| None) {
                out.insert("Passengers", passengers);
            }
        }
        return Some(out);
    }
    // M11d SK-V: a vehicle keeps its stored compound as the baseline of the common keys
    // and writes the live ones back when they changed ([`vehicle::nbt`]'s ownership rule).
    if let EntityKind::Vehicle(vehicle) = &entity.kind {
        let mut vehicle = vehicle.clone();
        super::vehicle::nbt::write_bridged_common_keys(&mut vehicle, &entity.base);
        let mut out = super::vehicle::nbt::encode(&vehicle);
        for (key, value) in entity.base.unknown.iter() {
            if !out.contains_key(key) {
                out.insert(key, value.clone());
            }
        }
        return Some(out);
    }
    let name = types::type_name(entity.base.type_id)?;
    let base = &entity.base;
    let mut out = encode_common(name, base);
    match &entity.kind {
        EntityKind::Item(item) => encode_item(&mut out, item)?,
        EntityKind::ExperienceOrb(orb) => encode_orb(&mut out, orb),
        EntityKind::FallingBlock(falling) => encode_falling(&mut out, falling),
        EntityKind::PrimedTnt(tnt) => encode_tnt(&mut out, tnt),
        EntityKind::Projectile(projectile) => {
            super::projectile::nbt::encode(&mut out, projectile);
        }
        EntityKind::AreaEffectCloud(cloud) => super::cloud::encode(&mut out, base, cloud),
        EntityKind::Mob(mob) => super::mob::nbt::encode(&mut out, base, mob),
        EntityKind::Fangs(fangs) => fangs.save(&mut out),
        EntityKind::OminousItemSpawner(spawner) => spawner.save(&mut out),
        EntityKind::Display(display) => display.write(&mut out),
        EntityKind::Interaction(interaction) => interaction.write(&mut out),
        EntityKind::Static(_)
        | EntityKind::Vehicle(_)
        | EntityKind::Lightning(_)
        | EntityKind::Marker => {}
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

/// The disk form of a record copied into another level (a dimension change, vanilla's
/// `restoreFrom`): only the entity's own data, with no `Passengers` list. The copy's riders
/// are moved separately by the caller or left behind; a stored rider list carried over would
/// materialize as extra entities when the destination chunk next loads. This holds for every
/// kind: a vehicle's stored baseline, a static record's stored compound and a simulated
/// record's opaque rider list are all left out.
pub fn encode_copy(entity: &Entity) -> Option<Compound> {
    let mut out = encode(entity)?;
    out.remove("Passengers");
    Some(out)
}

/// `Entity.save` of a stored record with its riders (M11b design D11): `None` for a passenger
/// whose vehicle is in `lookup` (it is saved inside the vehicle); otherwise [`encode`] with
/// `Passengers` holding every stored passenger (recursively, `saveAsPassenger`) followed by the
/// opaque ones.
pub fn encode_root<'a>(
    entity: &'a Entity,
    lookup: &dyn Fn(i32) -> Option<&'a Entity>,
) -> Option<Compound> {
    if entity
        .base
        .vehicle
        .is_some_and(|vehicle| lookup(vehicle).is_some())
    {
        return None;
    }
    encode_tree(entity, lookup)
}

/// [`encode`] with the stored passengers in `Passengers`.
fn encode_tree<'a>(
    entity: &'a Entity,
    lookup: &dyn Fn(i32) -> Option<&'a Entity>,
) -> Option<Compound> {
    let mut out = encode(entity)?;
    // M11d SK-V: a vehicle's stored list is never trusted (it may hold a rider that already
    // left or a player's stale entry): it is rebuilt from the live graph, exactly once,
    // through the same single writer as every other root.
    if matches!(entity.kind, EntityKind::Vehicle(_)) {
        out.remove("Passengers");
        if let Some(passengers) =
            passengers_tag(&entity.base.passenger_ids, &entity.base.passengers, lookup)
        {
            out.insert("Passengers", passengers);
        }
        return Some(out);
    }
    if entity.base.passenger_ids.is_empty() {
        return Some(out);
    }
    if let Some(passengers) =
        passengers_tag(&entity.base.passenger_ids, &entity.base.passengers, lookup)
    {
        out.insert("Passengers", passengers);
    }
    Some(out)
}

/// The single `Passengers` list of a root save, `None` when it is empty: every stored
/// passenger record of `passenger_ids` in order (recursively), then the opaque
/// `passengers`. An id without a record (a player is never a stored record) is skipped,
/// and an opaque player compound is never written, so players never serialize.
pub(crate) fn passengers_tag<'a>(
    passenger_ids: &[i32],
    opaque: &[Compound],
    lookup: &dyn Fn(i32) -> Option<&'a Entity>,
) -> Option<Tag> {
    let mut list: Vec<Tag> = passenger_ids
        .iter()
        .filter_map(|id| lookup(*id))
        .filter_map(|passenger| encode_tree(passenger, lookup))
        .map(Tag::Compound)
        .collect();
    list.extend(
        opaque
            .iter()
            .filter(|compound| {
                compound.string("id").map(full_name).as_deref() != Some("minecraft:player")
            })
            .cloned()
            .map(Tag::Compound),
    );
    if list.is_empty() {
        None
    } else {
        Some(Tag::List(list))
    }
}

/// The simulated passengers of a decoded record (`loadEntityRecursive`'s passengers): each
/// compound of its opaque `Passengers` that decodes into a record (its constructor draws from
/// `e`, in order) is taken out; the others stay opaque. The caller adds them and links them
/// ([`super::mount::link`]).
pub fn take_passenger_records(entity: &mut Entity, e: &mut JavaRandom) -> Vec<Entity> {
    let stored = std::mem::take(&mut entity.base.passengers);
    let pos = entity.base.pos;
    let mut records = Vec::new();
    for mut compound in stored {
        // A passenger compound with no `Pos` is made where its vehicle is.
        if compound.get("Pos").is_none() {
            compound.insert(
                "Pos",
                Tag::List(vec![
                    Tag::Double(pos.x),
                    Tag::Double(pos.y),
                    Tag::Double(pos.z),
                ]),
            );
        }
        match decode_with(&compound, e) {
            Decoded::Record(record) => records.push(*record),
            Decoded::Opaque(kept) => entity.base.passengers.push(kept),
        }
    }
    records
}

// =============================================================================================
// Common keys
// =============================================================================================

/// The common keys of `stored` into a fresh base of type `type_id` with the synched values
/// they set (M10b: the codecs of [`super::projectile::nbt`] and [`super::cloud`]). Keys outside
/// the common set and `kind_keys` are kept as unknown keys, in disk order. `None` without a
/// valid `Pos`.
pub(crate) fn decode_common(
    stored: &Compound,
    type_id: i32,
    kind_keys: &[&str],
) -> Option<EntityBase> {
    let mut base = decode_base(stored, type_id, kind_keys)?;
    load_synched_flags(&mut base);
    Some(base)
}

/// `getMaxAirSupply()` of the type: what a missing `Air` loads as.
fn max_air_supply(type_id: i32) -> i32 {
    super::mob::air::rule(type_id).max
}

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
        // `Entity.load` stores the rotation through the raw setters (the old rotation
        // takes it), then `setRot` wraps the yaw by `% 360`: a yaw saved unwrapped on
        // exactly 360.0 reloads as 0.0. The pitch keeps the setter's own form
        // (`% 360`, clamped to ±90).
        base.old_yaw = if yaw.is_finite() { yaw } else { 0.0 };
        base.yaw = if yaw.is_finite() { yaw % 360.0 } else { 0.0 };
        base.pitch = if pitch.is_finite() {
            (pitch % 360.0).clamp(-90.0, 90.0)
        } else {
            0.0
        };
        base.old_pitch = base.pitch;
    }
    base.fall_distance = stored.double("fall_distance").unwrap_or(0.0);
    base.remaining_fire_ticks = i32::from(stored.short("Fire").unwrap_or(0));
    base.air = stored
        .short("Air")
        .map_or_else(|| max_air_supply(type_id), i32::from);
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
    let doubles = |v: Vec3| {
        Tag::List(vec![
            Tag::Double(pos_zero(v.x)),
            Tag::Double(pos_zero(v.y)),
            Tag::Double(pos_zero(v.z)),
        ])
    };
    // Saved as shorts, like vanilla's `(short)` casts.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (short) casts")]
    let (fire, air) = (base.remaining_fire_ticks as i16, base.air as i16);
    let mut out = Compound::new()
        .with("id", name)
        .with("Pos", doubles(base.pos))
        .with("Motion", doubles(base.motion))
        .with(
            "Rotation",
            Tag::List(vec![
                Tag::Float(pos_zero_f(base.yaw)),
                Tag::Float(pos_zero_f(base.pitch)),
            ]),
        )
        .with("fall_distance", pos_zero(base.fall_distance))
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
        .get("BlockState")
        .and_then(read_state_tag)
        .filter(|&s| !plank_data::blocks::is_air(s))
        .unwrap_or(sand);
    // `startPos` is synched only: a loaded block starts from the origin, like vanilla.
    let mut falling = FallingBlockEntity::new(state, BlockPos::new(0, 0, 0));
    falling.time = stored.int("Time").unwrap_or(0);
    falling.hurt_entities = stored
        .boolean("HurtEntities")
        .unwrap_or_else(|| is_anvil(state));
    falling.fall_damage_per_distance = stored.float("FallHurtAmount").unwrap_or(0.0);
    falling.fall_damage_max = stored.int("FallHurtMax").unwrap_or(40);
    falling.drop_item = stored.boolean("DropItem").unwrap_or(true);
    falling.block_data = stored.compound("TileEntityData").cloned();
    falling.cancel_drop = stored.boolean("CancelDrop").unwrap_or(false);
    falling
}

fn encode_falling(out: &mut Compound, falling: &FallingBlockEntity) {
    out.insert("BlockState", state_tag(falling.state));
    out.insert("Time", falling.time);
    out.insert("DropItem", falling.drop_item);
    out.insert("HurtEntities", falling.hurt_entities);
    out.insert(
        "FallHurtAmount",
        pos_zero_f(falling.fall_damage_per_distance),
    );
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
        .get("block_state")
        .and_then(read_state_tag)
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
    out.insert("block_state", state_tag(tnt.block_state));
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

/// A block state as `BlockState.CODEC` writes it: the block name for its default state, else
/// `{id: name, properties: {name: value, ...}}` with every property (an unknown state writes
/// as air).
pub fn state_tag(state: u16) -> Tag {
    let Some(block) = block_of_state(state) else {
        return Tag::String("minecraft:air".to_owned());
    };
    if state == block.default_state {
        return Tag::String(block.name.to_owned());
    }
    let mut properties = Compound::new();
    for (name, value) in plank_data::blocks::property_values_in_version(state) {
        properties.insert(name, value);
    }
    Tag::Compound(
        Compound::new()
            .with("id", block.name)
            .with("properties", properties),
    )
}

/// Reads a block state as `BlockState.CODEC` does: a name string (Plank's earlier
/// `name[key=value]` strings too) or an `{id, properties}` compound whose properties are read
/// leniently. Anything else, or an unknown block, is `None`.
pub fn read_state_tag(tag: &Tag) -> Option<u16> {
    match tag {
        Tag::String(text) => parse_state(text),
        Tag::Compound(compound) => {
            let name = compound.string("id")?;
            let block = if name.contains(':') {
                plank_data::blocks::block_in_version(name)?
            } else {
                plank_data::blocks::block_in_version(&format!("minecraft:{name}"))?
            };
            let Some(properties) = compound.compound("properties") else {
                return Some(block.default_state);
            };
            // A property the running version does not have is ignored, as the lenient
            // codec does with an unknown one.
            let pairs = properties.iter().filter_map(|(key, value)| {
                let value = value.as_str()?;
                plank_data::blocks::property_in_version(block, key).map(|_| (key, value))
            });
            Some(block.state_with_lenient(pairs).state)
        }
        _ => None,
    }
}

/// The 26.3 string form of a block state: the block name, then the properties that differ
/// from the block's default state in brackets (`minecraft:anvil[facing=east]`). An unknown
/// state writes as air.
pub fn state_string(state: u16) -> String {
    let Some(block) = block_of_state(state) else {
        return "minecraft:air".to_owned();
    };
    let defaults = plank_data::blocks::property_values_in_version(block.default_state);
    let values = plank_data::blocks::property_values_in_version(state);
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
        plank_data::blocks::block_in_version(name)?
    } else {
        plank_data::blocks::block_in_version(&format!("minecraft:{name}"))?
    };
    let pairs = properties
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .filter(|(k, _)| plank_data::blocks::property_in_version(block, k).is_some());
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

/// `DoubleTag.valueOf`: a zero of either sign is the shared positive `ZERO` tag, so a collided
/// axis (`-v × 0`) saves as `0d`, never `-0d`.
#[allow(clippy::float_cmp, reason = "Java's == 0.0, true for both zeros")]
fn pos_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

/// `FloatTag.valueOf`: the same for floats.
#[allow(clippy::float_cmp, reason = "Java's == 0.0f, true for both zeros")]
fn pos_zero_f(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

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

/// A stored block position, read like `BlockPos.CODEC`: an int array, or any other numeric
/// collection of three elements (a command writes `[x,y,z]` as a list).
pub(crate) fn block_pos(tag: &Tag) -> Option<BlockPos> {
    let [x, y, z] = super::leash::int_stream(tag)?[..] else {
        return None;
    };
    Some(BlockPos::new(x, y, z))
}

fn read_uuid(stored: &Compound, key: &str) -> Option<u128> {
    match stored.int_array(key)? {
        parts @ [_, _, _, _] => Some(parts.iter().fold(0u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stored displays, interactions and markers load as records: keys Plank does not own
    /// are kept, only an interaction takes its box from `width`, a marker drops listed
    /// passengers, and a compound without a position stays opaque.
    #[test]
    fn displays_interactions_and_markers_load_as_records() {
        for name in [
            "minecraft:block_display",
            "minecraft:item_display",
            "minecraft:text_display",
            "minecraft:interaction",
            "minecraft:marker",
        ] {
            let unplaced = Compound::new().with("id", name);
            assert_eq!(decode(&unplaced), Decoded::Opaque(unplaced.clone()));
            let rider = Compound::new().with("id", "minecraft:item_display");
            let stored = unplaced
                .with(
                    "Pos",
                    Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
                )
                .with("width", 2.5_f32)
                .with("data", Compound::new().with("x", 1_i32))
                .with("Paper.Origin", 1_i32)
                .with("Passengers", Tag::List(vec![Tag::Compound(rider)]));
            let Decoded::Record(record) = decode(&stored) else {
                panic!("{name} is a record");
            };
            let riders = usize::from(name != "minecraft:marker");
            assert_eq!(record.base.passengers.len(), riders, "{name}");
            let width = if name == "minecraft:interaction" {
                2.5
            } else {
                0.0
            };
            assert!((record.base.width - width).abs() < f32::EPSILON, "{name}");
            let out = encode(&record).unwrap();
            assert_eq!(out.int("Paper.Origin"), Some(1), "{name}");
            assert_eq!(out.float("width"), Some(2.5), "{name}");
            assert!(out.compound("data").is_some(), "{name}");
        }
    }

    /// A load forces the interpolation start into the first update; a display with every
    /// default sends nothing else.
    #[test]
    fn a_default_display_sends_only_the_interpolation_start() {
        use super::super::data::DataValue;

        for name in [
            "minecraft:block_display",
            "minecraft:item_display",
            "minecraft:text_display",
        ] {
            let stored = Compound::new().with("id", name).with(
                "Pos",
                Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
            );
            let Decoded::Record(mut record) = decode(&stored) else {
                panic!("{name} is a record");
            };
            let type_id = record.base.type_id;
            assert!(record.base.data.values().is_empty(), "{name}");
            assert_eq!(
                record.base.data.pack_dirty_typed(type_id),
                [(8, DataValue::Int(0))],
                "{name}"
            );
        }
    }

    /// A loaded or summoned wolf without an owner runs `applyTamingSideEffects`: it has the
    /// `max_health` instance with base 8.
    #[test]
    fn a_loaded_wolf_without_owner_has_its_max_health_instance() {
        let stored = Compound::new().with("id", "minecraft:wolf").with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
        );
        let Decoded::Record(record) = decode(&stored) else {
            panic!("a record");
        };
        let EntityKind::Mob(mob) = &record.kind else {
            panic!("not a mob");
        };
        let instance = mob.living.attributes.instance("minecraft:max_health");
        assert!(instance.is_some(), "no instance");
        assert_eq!(mob.living.attributes.base("minecraft:max_health"), 8.0);
    }

    /// A missing `Air` loads as the type's `getMaxAirSupply()`.
    #[test]
    fn a_missing_air_loads_as_the_types_maximum() {
        for (name, air) in [
            ("minecraft:axolotl", 6000),
            ("minecraft:dolphin", 4800),
            ("minecraft:cow", 300),
        ] {
            let stored = Compound::new().with("id", name).with(
                "Pos",
                Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
            );
            let Decoded::Record(record) = decode(&stored) else {
                panic!("{name} is a record");
            };
            assert_eq!(record.base.air, air, "{name}");
        }
    }

    /// The typed records of those types save the common keys and their own.
    #[test]
    fn display_interaction_and_marker_records_save_their_keys() {
        let record = |name: &str, kind: EntityKind| {
            let type_id = types::type_id(name).unwrap();
            let pos = Vec3::new(0.5, 64.0, 0.5);
            let base = EntityBase::new(1, 0, type_id, pos, 0.0, 0.0);
            encode(&Entity { base, kind }).unwrap()
        };
        let interaction = Interaction {
            width: 2.5,
            ..Interaction::default()
        };
        let out = record(
            "minecraft:interaction",
            EntityKind::Interaction(interaction),
        );
        assert_eq!(out.float("width"), Some(2.5));
        assert_eq!(out.boolean("response"), Some(false));
        let display = Display::of_type("minecraft:block_display").unwrap();
        let out = record(
            "minecraft:block_display",
            EntityKind::Display(Box::new(display)),
        );
        assert!(out.contains_key("block_state"), "{out:?}");
        let out = record("minecraft:marker", EntityKind::Marker);
        assert_eq!(out.string("id"), Some("minecraft:marker"));
        assert!(out.contains_key("Pos"));
    }

    /// An entity type only 26.4 has is unknown to a 26.3 session: its stored compound stays
    /// opaque and unchanged instead of becoming a live record, and 26.4 decodes it.
    #[test]
    fn entity_type_names_follow_the_running_version() {
        let stored = Compound::new().with("id", "minecraft:frostbite").with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
        );
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            assert_eq!(decode(&stored), Decoded::Opaque(stored.clone()));
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let id = types::type_id("minecraft:frostbite").unwrap();
            let Decoded::Record(record) = decode(&stored) else {
                panic!("expected a record");
            };
            assert_eq!(record.base.type_id, id);
            assert!(matches!(record.kind, EntityKind::Mob(_)));
        });
    }

    /// Loading a new document (`Entity.load`, the `/data` command) gives a missing or
    /// unreadable field its load default and refuses a non-finite position or rotation; the
    /// stored-entity decoder keeps its opaque policy for a compound it cannot read.
    #[test]
    fn load_document_follows_entity_load_and_keeps_the_stored_decoder_opaque() {
        let item_without_stack = Compound::new()
            .with("id", "minecraft:item")
            .with("Pos", Tag::List(vec![Tag::Double(1.0); 3]))
            .with("Item", Compound::new().with("id", "minecraft:nope"));
        assert!(matches!(decode(&item_without_stack), Decoded::Opaque(_)));
        assert_eq!(
            load_document(&item_without_stack, "minecraft:item"),
            LoadOutcome::Discarded
        );

        let orb_without_pos = Compound::new().with("id", "minecraft:experience_orb");
        assert!(matches!(decode(&orb_without_pos), Decoded::Opaque(_)));
        let LoadOutcome::Record(orb) = load_document(&orb_without_pos, "minecraft:experience_orb")
        else {
            panic!("a missing Pos is the origin, not a failed load");
        };
        assert_eq!(orb.base.pos, Vec3::new(0.0, 0.0, 0.0));

        let bad_pos = Compound::new().with("id", "minecraft:experience_orb").with(
            "Pos",
            Tag::List(vec![
                Tag::Double(f64::NAN),
                Tag::Double(0.0),
                Tag::Double(0.0),
            ]),
        );
        assert_eq!(
            load_document(&bad_pos, "minecraft:experience_orb"),
            LoadOutcome::Invalid
        );
        let bad_rotation = Compound::new()
            .with("id", "minecraft:experience_orb")
            .with("Pos", Tag::List(vec![Tag::Double(0.0); 3]))
            .with(
                "Rotation",
                Tag::List(vec![Tag::Float(f32::NAN), Tag::Float(0.0)]),
            );
        assert_eq!(
            load_document(&bad_rotation, "minecraft:experience_orb"),
            LoadOutcome::Invalid
        );

        // An unreadable HurtEntities behaves like a missing one: an anvil still hurts.
        let anvil = Compound::new()
            .with("id", "minecraft:falling_block")
            .with("Pos", Tag::List(vec![Tag::Double(0.0); 3]))
            .with("BlockState", "minecraft:anvil")
            .with("HurtEntities", "oops");
        let LoadOutcome::Record(anvil) = load_document(&anvil, "minecraft:falling_block") else {
            panic!("expected a falling block");
        };
        let EntityKind::FallingBlock(anvil) = &anvil.kind else {
            panic!("not a falling block");
        };
        assert!(anvil.hurt_entities);
    }

    /// A yaw of exactly 360 saved and reloaded comes back as 0, as the official load does:
    /// `saveWithoutId` writes the yaw unwrapped (movement control can leave it on exactly
    /// 360.0), and `Entity.load` passes it through `setRot`, whose `% 360` wraps it. The
    /// same wrap takes 370 to 10 and -370 to -10, and a yaw inside one turn is untouched.
    #[test]
    fn a_yaw_of_360_saved_and_reloaded_is_0() {
        for (stored_yaw, loaded_yaw) in [
            (360.0_f32, 0.0_f32),
            (-360.0, 0.0),
            (370.0, 10.0),
            (-370.0, -10.0),
            (45.0, 45.0),
            (359.5, 359.5),
        ] {
            let stored = Compound::new()
                .with("id", "minecraft:experience_orb")
                .with(
                    "Pos",
                    Tag::List(vec![Tag::Double(0.0), Tag::Double(64.0), Tag::Double(0.0)]),
                )
                .with(
                    "Rotation",
                    Tag::List(vec![Tag::Float(stored_yaw), Tag::Float(0.0)]),
                );
            let Decoded::Record(record) = decode(&stored) else {
                panic!("expected a record for yaw {stored_yaw}");
            };
            assert_eq!(record.base.yaw, loaded_yaw, "yaw {stored_yaw} loaded");
            let saved = encode(&record).expect("the record encodes");
            assert_eq!(
                saved.numbers("Rotation"),
                Some(vec![f64::from(loaded_yaw), 0.0]),
                "yaw {stored_yaw} saved and reloaded as {loaded_yaw}"
            );
        }
    }

    /// Paper's spawn reason (`Paper.SpawnReason`, the Bukkit enum name): a saved reason is
    /// owned by the mob (not kept as an unknown key) and written back; without one, the load
    /// default applies (mob-spawner mobs are `SPAWNER`, a non-persistent animal or fish that
    /// would not despawn is `NATURAL`, everything else `DEFAULT`).
    #[test]
    fn mob_spawn_reason_loads_saves_and_defaults_as_paper() {
        fn mob(id: &str, extra: &Compound) -> Compound {
            let mut stored = Compound::new().with("id", id).with(
                "Pos",
                Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
            );
            for (key, value) in extra.iter() {
                stored.insert(key, value.clone());
            }
            stored
        }
        fn reason_of(stored: &Compound) -> (Option<String>, bool) {
            let Decoded::Record(record) = decode(stored) else {
                panic!("expected a mob record for {stored:?}");
            };
            let unknown_keeps = record.base.unknown.contains_key("Paper.SpawnReason");
            let saved = encode(&record).expect("the mob encodes");
            (
                saved.string("Paper.SpawnReason").map(str::to_owned),
                unknown_keeps,
            )
        }

        let breeding = mob(
            "minecraft:cow",
            &Compound::new().with("Paper.SpawnReason", "BREEDING"),
        );
        assert_eq!(reason_of(&breeding), (Some("BREEDING".to_owned()), false));
        assert_eq!(
            reason_of(&mob("minecraft:cow", &Compound::new())),
            (Some("NATURAL".to_owned()), false)
        );
        assert_eq!(
            reason_of(&mob(
                "minecraft:cow",
                &Compound::new().with("PersistenceRequired", true)
            )),
            (Some("DEFAULT".to_owned()), false)
        );
        assert_eq!(
            reason_of(&mob("minecraft:zombie", &Compound::new())),
            (Some("DEFAULT".to_owned()), false)
        );
        assert_eq!(
            reason_of(&mob(
                "minecraft:zombie",
                &Compound::new().with("Paper.FromMobSpawner", true)
            )),
            (Some("SPAWNER".to_owned()), false)
        );
        assert_eq!(
            reason_of(&mob(
                "minecraft:zombie",
                &Compound::new().with("Paper.SpawnReason", "NOPE")
            )),
            (Some("DEFAULT".to_owned()), false)
        );
    }

    /// A state's name follows the running version: 26.4's extra jukebox property is read
    /// leniently (ignored) and never written by a 26.3 session.
    #[test]
    fn state_names_follow_the_running_version() {
        let text = "minecraft:jukebox[has_record=true,playlist_mode=true]";
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let state = parse_state(text).unwrap();
            assert_eq!(
                crate::blocks::families::state::get(state, "playlist_mode"),
                Some("true")
            );
            assert!(state_string(state).contains("playlist_mode=true"));
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let state = parse_state(text).unwrap();
            assert_eq!(
                crate::blocks::families::state::get(state, "has_record"),
                Some("true")
            );
            assert_eq!(
                crate::blocks::families::state::get(state, "playlist_mode"),
                None
            );
            assert!(!state_string(state).contains("playlist_mode"));
            // A block 26.4 added is unknown.
            assert_eq!(parse_state("minecraft:brittle_ice"), None);
        });
    }

    /// A cross-level copy carries no rider list for any kind: a vehicle's stored baseline, a
    /// simulated record's opaque riders and a static record's stored compound alike, while
    /// the plain save form keeps the list.
    #[test]
    fn a_copy_carries_no_rider_list() {
        let pos = Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]);
        let rider = Compound::new()
            .with("id", "minecraft:chicken")
            .with("Pos", pos.clone())
            .with("UUID", Tag::IntArray(vec![9, 9, 9, 9]));
        for id in [
            "minecraft:minecart",
            "minecraft:oak_boat",
            "minecraft:pig",
            "minecraft:armor_stand",
        ] {
            let stored = Compound::new()
                .with("id", id)
                .with("Pos", pos.clone())
                .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
                .with("Passengers", Tag::List(vec![Tag::Compound(rider.clone())]));
            let Decoded::Record(record) = decode(&stored) else {
                panic!("expected a record for {id}");
            };
            let copy = encode_copy(&record).unwrap_or_else(|| panic!("{id} encodes"));
            assert!(!copy.contains_key("Passengers"), "{id}: {copy:?}");
            assert!(
                encode(&record).is_some_and(|saved| saved.contains_key("Passengers")),
                "{id}: the plain save form keeps the list"
            );
            let Decoded::Record(back) = decode(&copy) else {
                panic!("the copy of {id} decodes");
            };
            assert!(back.base.passengers.is_empty(), "{id}");
            assert!(back.base.passenger_ids.is_empty(), "{id}");
        }
    }

    /// `TypedEntityData.loadInto`: the data's keys land on the live record, the rest of it
    /// and the UUID stay.
    #[test]
    fn entity_data_merges_into_a_live_record_and_keeps_its_uuid() {
        let pos = Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]);
        let stored = Compound::new()
            .with("id", "minecraft:pig")
            .with("Pos", pos)
            .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
            .with("Silent", Tag::Byte(1));
        let Decoded::Record(mut record) = decode(&stored) else {
            panic!("expected a record");
        };
        let uuid = record.base.uuid;
        let before = encode(&record);

        let id_only = Compound::new().with("id", "minecraft:cow");
        assert!(matches!(
            apply_entity_data(&mut record, &id_only),
            AppliedLoad::Kept
        ));
        assert_eq!(encode(&record), before, "an id alone changes nothing");

        let data = Compound::new()
            .with("id", "minecraft:cow")
            .with("NoGravity", Tag::Byte(1))
            .with("UUID", Tag::IntArray(vec![5, 6, 7, 8]));
        assert!(matches!(
            apply_entity_data(&mut record, &data),
            AppliedLoad::Kept
        ));
        assert!(record.base.no_gravity);
        assert!(record.base.silent, "a key the data lacks stays");
        assert_eq!(record.base.uuid, uuid);
        assert_eq!(types::type_name(record.base.type_id), Some("minecraft:pig"));
    }

    /// A loaded position forgets the known one (`Entity.load` ends in `reapplyPosition`): the
    /// next base tick's speed is zero.
    #[test]
    fn a_loaded_position_has_no_speed() {
        let mut world = crate::world::memory::MemoryWorld::new();
        let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
        world
            .context()
            .entities
            .get_mut(cow)
            .unwrap()
            .base
            .compute_speed();
        let merge = plank_nbt::Compound::new().with(
            "Pos",
            plank_nbt::Tag::List([10.5, 64.0, 0.5].map(plank_nbt::Tag::Double).to_vec()),
        );
        load_into(&mut world, cow, &merge);
        let base = &mut world.context().entities.get_mut(cow).unwrap().base;
        base.compute_speed();
        assert_eq!(base.last_known_speed(), Vec3::ZERO);
    }
}
